//! Loading and checking definitions files.

use obdkit_defs::{
    ByteOrder, Decoded, DefinitionError, Definitions, Interpretation, ModelYears, Request,
    Verification,
};
use serde_json::{json, Value};

const EXAMPLE: &str = include_str!("fixtures/example.json");

fn example() -> Value {
    serde_json::from_str(EXAMPLE).unwrap()
}

fn load(json: &Value) -> Result<Definitions, DefinitionError> {
    Definitions::from_json(&json.to_string())
}

/// Loads the example after `change` has edited it, and returns the refusal.
fn refusal(change: impl FnOnce(&mut Value)) -> DefinitionError {
    let mut json = example();
    change(&mut json);
    load(&json).expect_err("the file should be refused")
}

#[test]
fn the_example_loads() {
    let definitions = Definitions::from_json(EXAMPLE).unwrap();
    assert_eq!(definitions.title, "Example electric vehicle");
    assert_eq!(definitions.control_units.len(), 2);
    assert_eq!(definitions.values.len(), 3);
    assert_eq!(definitions.trouble_codes.len(), 2);

    let battery = definitions.control_unit("battery").unwrap();
    assert_eq!(battery.request_id, 0x7E5);
    assert_eq!(battery.response_id, Some(0x7ED));
    assert_eq!(battery.bit_rate, Some(500_000));
    assert_eq!(
        battery.provenance.verification,
        Verification::ObservedOnVehicle
    );
    let charger = definitions.control_unit("charger").unwrap();
    assert_eq!(charger.response_id, None);
    assert_eq!(charger.bit_rate, None);

    let voltage = definitions.value("PACK_VOLTAGE").unwrap();
    assert_eq!(voltage.request.bytes(), [0x22, 0x1E, 0x3B]);
    assert_eq!(voltage.request, Request::new(0x22, &[0x1E, 0x3B]).unwrap());
    assert!(!voltage.bits.signed);
    assert_eq!(voltage.bits.byte_order, ByteOrder::Big);
    assert_eq!(voltage.model_years, None);

    let current = definitions.value("PACK_CURRENT").unwrap();
    assert!(current.bits.signed);
    assert_eq!(current.bits.byte_order, ByteOrder::Little);
    assert!(current.model_years.as_ref().unwrap().includes(2019));
    assert!(!current.model_years.as_ref().unwrap().includes(2016));

    let source = &definitions.sources[&voltage.provenance.source];
    assert_eq!(source.name, "Readings taken with obdkit");
    assert_eq!(source.retrieved, "2026-02-01");

    assert_eq!(
        definitions.trouble_code("P0A80")[0].text,
        "Replace hybrid battery pack"
    );
    assert_eq!(
        definitions.trouble_code("U0111")[0].control_unit.as_deref(),
        Some("charger")
    );
    assert!(definitions.trouble_code("P0000").is_empty());
}

#[test]
fn the_example_values_decode() {
    let definitions = Definitions::from_json(EXAMPLE).unwrap();
    let decode = |id: &str, response: &[u8]| definitions.value(id).unwrap().decode(response);
    // 0x05DC is 1500, a quarter of a volt each.
    assert_eq!(
        decode("PACK_VOLTAGE", &[0x62, 0x1E, 0x3B, 0x05, 0xDC]),
        Ok(Decoded::Number(375.0))
    );
    // Little-endian 0xFF38 is -200: -200 * 5 / 100 - 2.
    assert_eq!(
        decode("PACK_CURRENT", &[0x62, 0x1E, 0x3D, 0x38, 0xFF]),
        Ok(Decoded::Number(-12.0))
    );
    // Little-endian 0x7FFF scales past the top of the range, which is the "no value" mark.
    assert_eq!(
        decode("PACK_CURRENT", &[0x62, 0x1E, 0x3D, 0xFF, 0x7F]),
        Ok(Decoded::NotAvailable)
    );
    assert_eq!(
        decode("CHARGE_STATE", &[0x61, 0x04, 0xFF, 0xF1]),
        Ok(Decoded::Label {
            raw: 1,
            label: "CHARGING".into()
        })
    );
}

#[test]
fn writing_and_reading_back_gives_the_same_definitions() {
    let definitions = Definitions::from_json(EXAMPLE).unwrap();
    let text = definitions.to_json().unwrap();
    assert_eq!(Definitions::from_json(&text).unwrap(), definitions);
    // Identifiers are written as hexadecimal text, the way the file was read.
    assert!(text.contains(r#""request_id": "7E5""#));
    assert!(text.contains(r#""identifier": "1E3B""#));
    assert!(text.contains(r#""response_id": null"#));
}

#[test]
fn an_entry_without_provenance_is_refused() {
    for (list, entry) in [
        ("control_units", "control unit `battery`"),
        ("values", "value `PACK_VOLTAGE`"),
        ("trouble_codes", "trouble code `P0A80`"),
    ] {
        let error = refusal(|json| {
            json[list][0].as_object_mut().unwrap().remove("provenance");
        });
        assert_eq!(
            error,
            DefinitionError::MissingProvenance {
                entry: entry.into()
            },
            "{list}"
        );
        assert_eq!(error.to_string(), format!("{entry} has no provenance"));

        let error = refusal(|json| json[list][0]["provenance"] = Value::Null);
        assert!(
            matches!(error, DefinitionError::MissingProvenance { .. }),
            "{list}"
        );
    }
}

#[test]
fn incomplete_provenance_is_refused() {
    for field in ["source", "verification"] {
        let error = refusal(|json| {
            json["values"][0]["provenance"]
                .as_object_mut()
                .unwrap()
                .remove(field);
        });
        assert!(
            matches!(error, DefinitionError::Json(_)),
            "{field}: {error}"
        );
        assert!(error.to_string().contains(field), "{error}");
    }
    let error = refusal(|json| json["values"][0]["provenance"]["verification"] = json!("probably"));
    assert!(matches!(error, DefinitionError::Json(_)), "{error}");
}

#[test]
fn provenance_must_name_a_described_source() {
    let error = refusal(|json| json["values"][1]["provenance"]["source"] = json!("somewhere"));
    assert_eq!(
        error,
        DefinitionError::UnknownSource {
            entry: "value `PACK_CURRENT`".into(),
            source: "somewhere".into()
        }
    );
    let error = refusal(|json| {
        json["sources"].as_object_mut().unwrap().remove("bench");
    });
    assert!(matches!(error, DefinitionError::UnknownSource { .. }));
}

#[test]
fn a_source_must_say_what_it_is_where_it_is_its_licence_and_when() {
    for field in ["name", "reference", "licence", "retrieved"] {
        let error = refusal(|json| {
            json["sources"]["handbook"]
                .as_object_mut()
                .unwrap()
                .remove(field);
        });
        assert!(
            matches!(error, DefinitionError::Json(_)),
            "{field}: {error}"
        );

        let error = refusal(|json| json["sources"]["handbook"][field] = json!("  "));
        assert!(
            matches!(&error, DefinitionError::Invalid { entry, .. } if entry == "source `handbook`"),
            "{field}: {error}"
        );
    }
    for date in [
        "yesterday",
        "2026-13-01",
        "2026-00-10",
        "2026-01-32",
        "26-01-15",
        "2026/01/15",
    ] {
        let error = refusal(|json| json["sources"]["handbook"]["retrieved"] = json!(date));
        assert!(matches!(error, DefinitionError::Invalid { .. }), "{date}");
    }
}

#[test]
fn a_service_that_is_not_read_only_is_refused() {
    // Clear codes, session control, security access, write by identifier, I/O control,
    // routine control, and the OBD control service.
    for service in ["04", "10", "14", "27", "2E", "2F", "31", "08", "3B", "FF"] {
        let error = refusal(|json| json["values"][0]["request"]["service"] = json!(service));
        assert_eq!(
            error,
            DefinitionError::ServiceNotReadOnly {
                entry: "value `PACK_VOLTAGE`".into(),
                service: u8::from_str_radix(service, 16).unwrap()
            }
        );
    }
    let error = refusal(|json| json["values"][0]["request"]["service"] = json!("2E"));
    assert_eq!(
        error.to_string(),
        "value `PACK_VOLTAGE` uses service 0x2E, which is not on the read-only list"
    );
}

#[test]
fn every_service_is_either_refused_or_one_values_can_be_read_with() {
    let usable = [0x01u8, 0x09, 0x1A, 0x21, 0x22];
    let read_only_without_a_value_layout = [
        0x02u8, 0x03, 0x05, 0x06, 0x07, 0x0A, 0x12, 0x13, 0x17, 0x18, 0x19, 0x3E,
    ];
    for service in 0u8..=0xFF {
        let mut json = example();
        json["values"][0]["request"]["service"] = json!(format!("{service:02X}"));
        json["values"][0]["request"]["identifier"] =
            json!(if service == 0x22 { "1E3B" } else { "3B" });
        let result = load(&json);
        if usable.contains(&service) {
            assert!(result.is_ok(), "service 0x{service:02X}: {result:?}");
        } else if read_only_without_a_value_layout.contains(&service) {
            assert!(
                matches!(result, Err(DefinitionError::ServiceNotSupported { .. })),
                "service 0x{service:02X}: {result:?}"
            );
        } else {
            assert!(
                matches!(result, Err(DefinitionError::ServiceNotReadOnly { .. })),
                "service 0x{service:02X}: {result:?}"
            );
        }
    }
}

#[test]
fn a_request_cannot_be_built_for_a_service_that_writes() {
    assert!(Request::new(0x2E, &[0x1E, 0x3B]).is_err());
    assert!(Request::new(0x10, &[0x03]).is_err());
    assert!(Request::new(0x19, &[0x02]).is_err());
    assert!(Request::new(0x22, &[0x1E]).is_err());
    assert!(Request::new(0x22, &[0x1E, 0x3B, 0x00]).is_err());
    assert!(Request::new(0x21, &[0x04]).is_ok());
}

#[test]
fn malformed_requests_are_refused() {
    for (service, identifier) in [
        ("22", "1E"),
        ("22", "1E3B00"),
        ("22", "1E3"),
        ("22", "ZZZZ"),
        ("0x22", "1E3B"),
        ("2", "1E3B"),
        ("21", "1E3B"),
    ] {
        let error = refusal(|json| {
            json["values"][0]["request"] = json!({ "service": service, "identifier": identifier });
        });
        assert!(
            matches!(error, DefinitionError::Json(_)),
            "{service} {identifier}: {error}"
        );
    }
    let error = refusal(|json| json["values"][0]["request"]["data"] = json!("00"));
    assert!(matches!(error, DefinitionError::Json(_)));
}

#[test]
fn division_by_zero_is_refused_on_load() {
    let error = refusal(|json| json["values"][0]["interpretation"]["div"] = json!(0));
    assert_eq!(
        error,
        DefinitionError::DivisionByZero {
            entry: "value `PACK_VOLTAGE`".into()
        }
    );
    let error = refusal(|json| json["values"][0]["interpretation"]["div"] = json!(-0.0));
    assert!(matches!(error, DefinitionError::DivisionByZero { .. }));
}

#[test]
fn impossible_bit_fields_are_refused() {
    let invalid = |change: fn(&mut Value)| {
        let error = refusal(change);
        assert!(
            matches!(&error, DefinitionError::Invalid { entry, .. } if entry.starts_with("value ")),
            "{error}"
        );
    };
    invalid(|json| json["values"][0]["bits"]["length"] = json!(0));
    invalid(|json| json["values"][0]["bits"]["length"] = json!(65));
    invalid(|json| json["values"][0]["bits"]["offset"] = json!(u32::MAX));
    // Little-endian needs whole bytes.
    invalid(|json| json["values"][1]["bits"]["offset"] = json!(4));
    invalid(|json| json["values"][1]["bits"]["length"] = json!(12));
    for bad in [json!(-1), json!(1.5), json!("8"), json!(4_294_967_296u64)] {
        let error = refusal(|json| json["values"][0]["bits"]["length"] = bad.clone());
        assert!(matches!(error, DefinitionError::Json(_)), "{bad}: {error}");
    }
}

#[test]
fn inconsistent_interpretations_are_refused() {
    let invalid = |change: fn(&mut Value)| {
        let error = refusal(change);
        assert!(matches!(error, DefinitionError::Invalid { .. }), "{error}");
    };
    invalid(|json| json["values"][0]["interpretation"]["min"] = json!(501));
    invalid(|json| json["values"][0]["interpretation"]["unit"] = json!(""));
    invalid(|json| json["values"][2]["interpretation"]["labels"] = json!({}));
    invalid(|json| json["values"][2]["bits"]["signed"] = json!(true));
    // 16 does not fit in four bits.
    invalid(|json| json["values"][2]["interpretation"]["labels"]["16"] = json!({"label": "X"}));
    invalid(|json| json["values"][2]["interpretation"]["labels"]["1"]["label"] = json!(" "));
    invalid(|json| json["values"][1]["model_years"] = json!({}));

    for change in [
        (|json| json["values"][0]["interpretation"]["kind"] = json!("text")) as fn(&mut Value),
        |json| json["values"][0]["interpretation"]["offset"] = json!(1),
        |json| json["values"][2]["interpretation"]["labels"]["-1"] = json!({"label": "X"}),
        |json| json["values"][2]["interpretation"]["labels"]["one"] = json!({"label": "X"}),
        |json| {
            json["values"][0]["interpretation"]
                .as_object_mut()
                .unwrap()
                .remove("unit");
        },
    ] {
        let error = refusal(change);
        assert!(matches!(error, DefinitionError::Json(_)), "{error}");
    }
}

#[test]
fn identifiers_must_be_unique_and_refer_to_something() {
    let duplicate = |change: fn(&mut Value)| {
        let error = refusal(change);
        assert!(
            matches!(error, DefinitionError::Duplicate { .. }),
            "{error}"
        );
    };
    duplicate(|json| json["control_units"][1]["id"] = json!("battery"));
    duplicate(|json| json["values"][1]["id"] = json!("PACK_VOLTAGE"));
    duplicate(|json| json["trouble_codes"][1] = json["trouble_codes"][0].clone());

    let error = refusal(|json| json["values"][0]["control_unit"] = json!("motor"));
    assert_eq!(
        error,
        DefinitionError::Invalid {
            entry: "value `PACK_VOLTAGE`".into(),
            problem: "there is no control unit `motor`".into()
        }
    );
    let error = refusal(|json| json["trouble_codes"][1]["control_unit"] = json!("motor"));
    assert!(matches!(error, DefinitionError::Invalid { .. }));
}

#[test]
fn the_same_code_may_have_a_text_per_control_unit() {
    let mut json = example();
    let mut specific = json["trouble_codes"][0].clone();
    specific["control_unit"] = json!("battery");
    specific["text"] = json!("Cell block deviation");
    json["trouble_codes"].as_array_mut().unwrap().push(specific);
    assert_eq!(load(&json).unwrap().trouble_code("P0A80").len(), 2);
}

#[test]
fn control_unit_addresses_are_checked() {
    for bad in ["800", "7E", "07E5", "0x7E5", "FFF"] {
        let error = refusal(|json| json["control_units"][0]["request_id"] = json!(bad));
        assert!(matches!(error, DefinitionError::Json(_)), "{bad}: {error}");
        let error = refusal(|json| json["control_units"][0]["response_id"] = json!(bad));
        assert!(matches!(error, DefinitionError::Json(_)), "{bad}: {error}");
    }
    let error = refusal(|json| json["control_units"][0]["request_id"] = json!(0x7E5));
    assert!(matches!(error, DefinitionError::Json(_)));
    let error = refusal(|json| json["control_units"][0]["response_id"] = json!("7E5"));
    assert!(matches!(error, DefinitionError::Invalid { .. }));
    let error = refusal(|json| json["control_units"][0]["protocol"] = json!("k-line"));
    assert!(matches!(error, DefinitionError::Json(_)));
    let error = refusal(|json| json["control_units"][0]["bit_rate"] = json!(0));
    assert!(matches!(error, DefinitionError::Invalid { .. }));
    // The answering identifier has to be stated, even when it is stated as unknown.
    let error = refusal(|json| {
        json["control_units"][1]
            .as_object_mut()
            .unwrap()
            .remove("response_id");
    });
    assert!(matches!(error, DefinitionError::Json(_)));
}

#[test]
fn trouble_codes_must_be_well_formed() {
    for bad in ["P0A8", "X0A80", "P4A80", "p0a80", "P0A80-1A", "P0G80", ""] {
        let error = refusal(|json| json["trouble_codes"][0]["code"] = json!(bad));
        assert!(
            matches!(error, DefinitionError::Invalid { .. }),
            "{bad}: {error}"
        );
    }
    let error = refusal(|json| json["trouble_codes"][0]["text"] = json!(""));
    assert!(matches!(error, DefinitionError::Invalid { .. }));
}

#[test]
fn the_format_and_version_are_checked() {
    assert_eq!(
        refusal(|json| json["format"] = json!("something-else")),
        DefinitionError::WrongFormat("something-else".into())
    );
    assert_eq!(
        refusal(|json| json["version"] = json!(2)),
        DefinitionError::UnsupportedVersion(2)
    );
    for field in ["format", "version", "title", "sources"] {
        let error = refusal(|json| {
            json.as_object_mut().unwrap().remove(field);
        });
        assert!(matches!(error, DefinitionError::Json(_)), "{field}");
    }
    assert!(matches!(
        Definitions::from_json("not json"),
        Err(DefinitionError::Json(_))
    ));
    assert!(matches!(
        Definitions::from_json("[]"),
        Err(DefinitionError::Json(_))
    ));
}

#[test]
fn unknown_fields_are_refused_everywhere() {
    for change in [
        (|json| json["extra"] = json!(1)) as fn(&mut Value),
        |json| json["sources"]["bench"]["author"] = json!("x"),
        |json| json["control_units"][0]["extended_address"] = json!("2A"),
        |json| json["values"][0]["write"] = json!("2E"),
        |json| json["values"][0]["bits"]["mask"] = json!(1),
        |json| json["values"][0]["provenance"]["confidence"] = json!(1),
        |json| json["values"][1]["model_years"]["except"] = json!([2018]),
        |json| json["values"][2]["interpretation"]["labels"]["0"]["colour"] = json!("x"),
        |json| json["trouble_codes"][0]["severity"] = json!(1),
    ] {
        let error = refusal(change);
        assert!(matches!(error, DefinitionError::Json(_)), "{error}");
    }
}

#[test]
fn a_file_with_only_sources_is_valid() {
    let json = json!({
        "format": "obdkit-definitions", "version": 1, "title": "Empty", "sources": {}
    });
    let definitions = load(&json).unwrap();
    assert_eq!(definitions, Definitions::new("Empty"));
}

#[test]
fn definitions_changed_in_memory_are_checked_before_they_are_written() {
    let mut definitions = Definitions::from_json(EXAMPLE).unwrap();
    if let Interpretation::Scaled { div, .. } = &mut definitions.values[0].interpretation {
        *div = 0.0;
    }
    assert!(matches!(
        definitions.to_json(),
        Err(DefinitionError::DivisionByZero { .. })
    ));
}

#[test]
fn model_years_cover_ranges_gaps_and_single_years() {
    let years = |from, to, list: &[u16]| ModelYears {
        from,
        to,
        years: list.iter().copied().collect(),
    };
    let between = years(Some(2015), Some(2017), &[]);
    assert!([2015, 2016, 2017].iter().all(|y| between.includes(*y)));
    assert!(!between.includes(2014) && !between.includes(2018));

    let single = years(Some(2016), Some(2016), &[]);
    assert!(single.includes(2016) && !single.includes(2015) && !single.includes(2017));

    let outside_a_gap = years(Some(2020), Some(2014), &[2016]);
    assert!(outside_a_gap.includes(2014) && outside_a_gap.includes(2020));
    assert!(outside_a_gap.includes(2016) && outside_a_gap.includes(2030));
    assert!(!outside_a_gap.includes(2015) && !outside_a_gap.includes(2019));

    assert!(years(Some(2017), None, &[]).includes(2017));
    assert!(!years(Some(2017), None, &[]).includes(2016));
    assert!(years(None, Some(2016), &[]).includes(2016));
    assert!(!years(None, Some(2016), &[]).includes(2017));
    assert!(years(None, None, &[2018]).includes(2018));
    assert!(!years(None, None, &[2018]).includes(2019));
}

#[test]
fn errors_say_what_went_wrong() {
    use obdkit_defs::DecodeError;
    for (error, text) in [
        (DecodeError::Empty, "the answer is empty"),
        (
            DecodeError::NegativeResponse { code: 0x31 },
            "the control unit refused the request with code 0x31",
        ),
        (
            DecodeError::WrongService {
                expected: 0x62,
                found: 0x61,
            },
            "the answer starts with 0x61, expected 0x62",
        ),
        (
            DecodeError::WrongIdentifier {
                expected: vec![0x1E, 0x3B],
                found: vec![0x1E, 0x3C],
            },
            "the answer is for identifier 1E3C, expected 1E3B",
        ),
        (
            DecodeError::TooShort {
                needed_bits: 24,
                available_bits: 16,
            },
            "the value needs 24 bits of data and the answer has 16",
        ),
        (
            DecodeError::InvalidBitField {
                offset: 4,
                length: 65,
            },
            "a bit field of 65 bits at offset 4 cannot be read",
        ),
        (
            DecodeError::DivisionByZero,
            "the definition divides by zero",
        ),
        (
            DecodeError::NotFinite,
            "the scaled value is not a finite number",
        ),
        (
            DecodeError::OutOfRange {
                value: 501.0,
                min: Some(0.0),
                max: Some(500.0),
            },
            "501 is outside the stated range (0 to 500)",
        ),
        (
            DecodeError::OutOfRange {
                value: -1.0,
                min: Some(0.0),
                max: None,
            },
            "-1 is outside the stated range (0 to no maximum)",
        ),
        (
            DecodeError::OutOfRange {
                value: 9.0,
                min: None,
                max: Some(5.0),
            },
            "9 is outside the stated range (no minimum to 5)",
        ),
        (
            DecodeError::NoLabel { raw: 7 },
            "the enumeration has no label for 7",
        ),
        (
            DecodeError::SignedEnumeration,
            "an enumeration cannot be signed",
        ),
    ] {
        assert_eq!(error.to_string(), text);
    }

    for (error, text) in [
        (
            refusal(|json| json["version"] = json!(9)),
            "format version 9 is not supported",
        ),
        (
            refusal(|json| json["format"] = json!("x")),
            "format is `x`, expected `obdkit-definitions`",
        ),
        (
            refusal(|json| json["values"][0]["provenance"]["source"] = json!("x")),
            "value `PACK_VOLTAGE` names the source `x`, which is not described",
        ),
        (
            refusal(|json| json["values"][0]["request"]["service"] = json!("19")),
            "value `PACK_VOLTAGE` uses service 0x19, which values cannot be read with",
        ),
        (
            refusal(|json| json["values"][0]["interpretation"]["div"] = json!(0)),
            "value `PACK_VOLTAGE` divides by zero",
        ),
        (
            refusal(|json| json["values"][1]["id"] = json!("PACK_VOLTAGE")),
            "value `PACK_VOLTAGE` is defined twice",
        ),
        (
            refusal(|json| json["trouble_codes"][0]["text"] = json!("")),
            "trouble code `P0A80`: `text` is empty",
        ),
    ] {
        assert_eq!(error.to_string(), text);
    }
    let error = refusal(|json| json["values"][0]["request"]["identifier"] = json!("1E"));
    assert!(
        error
            .to_string()
            .contains("service 0x22 takes an identifier of 2 byte(s)"),
        "{error}"
    );
}

#[test]
fn a_control_unit_has_only_identifiers_the_driver_accepts() {
    // 700 to 7FF, and not the functional address 7DF.
    for (request, response, problem) in [
        (
            "123",
            json!("456"),
            "123 is outside the diagnostic identifier range 700 to 7FF",
        ),
        (
            "000",
            json!("001"),
            "000 is outside the diagnostic identifier range 700 to 7FF",
        ),
        (
            "6FF",
            Value::Null,
            "6FF is outside the diagnostic identifier range 700 to 7FF",
        ),
        (
            "7E0",
            json!("6E8"),
            "6E8 is outside the diagnostic identifier range 700 to 7FF",
        ),
        (
            "7DF",
            json!("7E8"),
            "7DF is the functional address, not one control unit",
        ),
        (
            "7DF",
            Value::Null,
            "7DF is the functional address, not one control unit",
        ),
        (
            "7E0",
            json!("7DF"),
            "7DF is the functional address, not one control unit",
        ),
    ] {
        let error = refusal(|json| {
            json["control_units"][0]["request_id"] = json!(request);
            json["control_units"][0]["response_id"] = response.clone();
        });
        assert_eq!(
            error,
            DefinitionError::Invalid {
                entry: "control unit `battery`".into(),
                problem: problem.into()
            },
            "{request} {response}"
        );
    }
    for (request, response) in [
        ("700", json!("7FF")),
        ("7FF", Value::Null),
        ("7E0", json!("7E8")),
    ] {
        let mut json = example();
        json["control_units"][0]["request_id"] = json!(request);
        json["control_units"][0]["response_id"] = response;
        assert!(load(&json).is_ok(), "{request}");
    }
}

#[test]
fn retrieval_dates_are_days_of_the_calendar() {
    for date in [
        "2024-02-29",
        "2000-02-29",
        "2026-02-28",
        "2026-12-31",
        "2026-04-30",
    ] {
        let mut json = example();
        json["sources"]["handbook"]["retrieved"] = json!(date);
        assert!(load(&json).is_ok(), "{date}");
    }
    for date in [
        "2026-01-00",
        "2026-02-30",
        "2026-02-29",
        "2026-04-31",
        "2100-02-29",
        "2026-1-15 ",
        "+026-01-15",
    ] {
        let error = refusal(|json| json["sources"]["handbook"]["retrieved"] = json!(date));
        assert!(matches!(error, DefinitionError::Invalid { .. }), "{date}");
    }
}

#[test]
fn a_file_needs_a_title() {
    for title in ["", "  "] {
        let error = refusal(|json| json["title"] = json!(title));
        assert_eq!(
            error,
            DefinitionError::Invalid {
                entry: "the file".into(),
                problem: "`title` is empty".into()
            }
        );
    }
    assert!(Definitions::new("").to_json().is_err());
}

#[test]
fn a_repeated_key_is_refused_wherever_it_is() {
    // Each of these would otherwise load, with the second field replacing the first.
    for (find, with) in [
        (r#""div": 4, "#, r#""div": 4, "div": 8, "#),
        (r#""mul": 5,"#, r#""mul": 5, "mul": 50,"#),
        (
            r#""id": "PACK_VOLTAGE","#,
            r#""id": "PACK_VOLTAGE", "id": "OTHER","#,
        ),
        (
            r#""request": { "service": "22", "identifier": "1E3B" },"#,
            r#""request": { "service": "22", "identifier": "1E3B", "service": "21" },"#,
        ),
        (r#""version": 1,"#, r#""version": 1, "version": 1,"#),
        (
            r#""0": { "label": "IDLE" },"#,
            r#""0": { "label": "IDLE" }, "0": { "label": "BUSY" },"#,
        ),
        (r#""bench": {"#, r#""handbook": {}, "bench": {"#),
    ] {
        assert!(EXAMPLE.contains(find), "{find}");
        let text = EXAMPLE.replacen(find, with, 1);
        let error = Definitions::from_json(&text).expect_err(with);
        assert!(
            matches!(&error, DefinitionError::Json(message) if message.contains("appears twice")),
            "{with}: {error}"
        );
    }
    // Text after the file is refused too.
    assert!(matches!(
        Definitions::from_json(&format!("{EXAMPLE} {{}}")),
        Err(DefinitionError::Json(_))
    ));
}

#[test]
fn numbers_load_as_the_nearest_floating_point_value() {
    // A constant that a faster, less exact number parser reads one step off.
    let text = EXAMPLE.replacen(r#""div": 4, "#, r#""div": -3.965435148300176e-254, "#, 1);
    assert_ne!(text, EXAMPLE);
    let definitions = Definitions::from_json(&text).unwrap();
    let Interpretation::Scaled { div, .. } =
        definitions.value("PACK_VOLTAGE").unwrap().interpretation
    else {
        panic!("scaled");
    };
    assert_eq!(div.to_bits(), (-3.965435148300176e-254f64).to_bits());
    let again = Definitions::from_json(&definitions.to_json().unwrap()).unwrap();
    assert_eq!(again, definitions);
}
