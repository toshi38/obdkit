//! Importing OBDb signalsets. The signalsets here are written by hand in the OBDb schema.

use obdkit_defs::obdb::{import, Import, ImportError, Origin, SkipReason};
use obdkit_defs::{
    BitField, ByteOrder, DecodeError, Decoded, DefinitionError, Definitions, Interpretation,
    Verification,
};
use serde_json::{json, Value};

const SIGNALSET: &str = include_str!("fixtures/obdb_signalset.json");

fn origin() -> Origin {
    Origin {
        name: "OBDb Example-EV".into(),
        reference: "https://example.org/OBDb/Example-EV/signalsets/v3/default.json".into(),
        licence: "CC-BY-SA-4.0".into(),
        retrieved: "2026-03-04".into(),
    }
}

fn imported() -> Import {
    import(SIGNALSET, &origin()).unwrap()
}

/// A signalset with one command, built from the given command fields and signal format.
fn one_signal(command: Value, fmt: Value) -> String {
    let mut full = json!({
        "hdr": "7E5", "rax": "7ED", "cmd": {"22": "1234"}, "freq": 1,
        "signals": [{ "id": "SIG", "name": "Signal", "fmt": fmt }]
    });
    for (key, value) in command.as_object().unwrap() {
        full[key] = value.clone();
    }
    json!({ "commands": [full] }).to_string()
}

/// Imports a signalset with one command and one signal and returns why it was skipped.
fn skip_reason(command: Value, fmt: Value) -> SkipReason {
    let result = import(&one_signal(command, fmt), &origin()).unwrap();
    assert!(
        result.definitions.values.is_empty(),
        "nothing should be imported"
    );
    assert!(result.definitions.control_units.is_empty());
    assert_eq!(
        result.report.skipped.len(),
        1,
        "{:?}",
        result.report.skipped
    );
    result.report.skipped[0].reason.clone()
}

fn plain_fmt() -> Value {
    json!({ "len": 8, "max": 255, "unit": "scalar" })
}

/// Imports one signal with the given format and decodes it from `data`.
fn decode(fmt: Value, data: &[u8]) -> Result<Decoded, DecodeError> {
    let result = import(&one_signal(json!({}), fmt), &origin()).unwrap();
    assert_eq!(result.report.skipped, [], "the signal should be imported");
    let mut response = vec![0x62, 0x12, 0x34];
    response.extend_from_slice(data);
    result.definitions.values[0].decode(&response)
}

#[test]
fn every_imported_entry_carries_the_origin_and_is_unverified() {
    let Import {
        definitions,
        report,
    } = imported();
    assert_eq!(report.commands, 3);
    assert_eq!(report.values, 8);
    assert_eq!(report.skipped, []);
    assert_eq!(definitions.title, "OBDb Example-EV");

    assert_eq!(definitions.sources.len(), 1);
    let source = &definitions.sources["obdb"];
    assert_eq!(source.name, "OBDb Example-EV");
    assert_eq!(
        source.reference,
        "https://example.org/OBDb/Example-EV/signalsets/v3/default.json"
    );
    assert_eq!(source.licence, "CC-BY-SA-4.0");
    assert_eq!(source.retrieved, "2026-03-04");

    assert_eq!(definitions.values.len(), 8);
    assert_eq!(definitions.control_units.len(), 3);
    for provenance in definitions
        .values
        .iter()
        .map(|value| &value.provenance)
        .chain(
            definitions
                .control_units
                .iter()
                .map(|unit| &unit.provenance),
        )
    {
        assert_eq!(provenance.source, "obdb");
        assert_eq!(provenance.verification, Verification::Unverified);
    }
}

#[test]
fn the_result_is_a_valid_definitions_file() {
    let definitions = imported().definitions;
    let text = definitions.to_json().unwrap();
    assert_eq!(Definitions::from_json(&text).unwrap(), definitions);
}

#[test]
fn control_units_come_from_the_addresses_and_the_ecu_list() {
    let definitions = imported().definitions;
    let battery = definitions.control_unit("7E5-7ED").unwrap();
    assert_eq!(
        (battery.request_id, battery.response_id),
        (0x7E5, Some(0x7ED))
    );
    assert_eq!(battery.name, "battery");
    assert_eq!(battery.bit_rate, None);

    // The entry that names the answering identifier wins over the one that does not.
    assert_eq!(definitions.control_unit("744-7AE").unwrap().name, "charger");

    // No `rax`: the answering identifier is recorded as unknown, not guessed.
    let motor = definitions.control_unit("7E6").unwrap();
    assert_eq!((motor.request_id, motor.response_id), (0x7E6, None));
    assert_eq!(motor.name, "Control unit 7E6");

    assert_eq!(
        definitions.value("EX_PACK_V").unwrap().control_unit,
        "7E5-7ED"
    );
    assert_eq!(
        definitions.value("EX_CHG_STATE").unwrap().control_unit,
        "744-7AE"
    );
    assert_eq!(definitions.value("EX_RPM").unwrap().control_unit, "7E6");
}

#[test]
fn requests_are_built_from_the_service_and_identifier() {
    let definitions = imported().definitions;
    let bytes = |id: &str| definitions.value(id).unwrap().request.bytes();
    assert_eq!(bytes("EX_PACK_V"), [0x22, 0x1E, 0x3B]);
    assert_eq!(bytes("EX_CHG_STATE"), [0x21, 0x04]);
    assert_eq!(bytes("EX_RPM"), [0x01, 0x0C]);
}

#[test]
fn signal_formats_are_converted_field_by_field() {
    let definitions = imported().definitions;
    let value = |id: &str| definitions.value(id).unwrap();

    let current = value("EX_PACK_I");
    assert_eq!(current.name, "Pack current");
    assert_eq!(
        current.description.as_deref(),
        Some("Positive while charging.")
    );
    assert_eq!(
        current.bits,
        BitField {
            offset: 16,
            length: 16,
            signed: true,
            byte_order: ByteOrder::Big
        }
    );
    assert_eq!(
        current.interpretation,
        Interpretation::Scaled {
            mul: 5.0,
            div: 100.0,
            add: -2.0,
            unit: "amps".into(),
            min: Some(-1500.0),
            max: Some(1500.0),
            not_available_at_or_below: None,
            not_available_at_or_above: Some(1500.0),
        }
    );

    // No `bix` is offset 0, no `min` is 0, no `mul` is 1, no `add` is 0.
    let voltage = value("EX_PACK_V");
    assert_eq!(voltage.bits.offset, 0);
    assert_eq!(
        voltage.interpretation,
        Interpretation::Scaled {
            mul: 1.0,
            div: 4.0,
            add: 0.0,
            unit: "volts".into(),
            min: Some(0.0),
            max: Some(500.0),
            not_available_at_or_below: None,
            not_available_at_or_above: None,
        }
    );

    assert_eq!(value("EX_ODO").bits.byte_order, ByteOrder::Little);
    // Least-significant-byte-first means nothing for a field within one byte.
    assert_eq!(value("EX_FLAG").bits.byte_order, ByteOrder::Big);

    // `max` not above `min`: the reference decoder applies no range.
    assert!(matches!(
        value("EX_RAW").interpretation,
        Interpretation::Scaled {
            min: None,
            max: None,
            ..
        }
    ));
}

#[test]
fn imported_values_decode_as_the_reference_decoder_does() {
    let definitions = imported().definitions;
    //            voltage     current     temp  odometer (LSB first)  flag  counter
    let answer = [
        0x62, 0x1E, 0x3B, 0x05, 0xDC, 0xFF, 0x38, 0x41, 0x40, 0xE2, 0x01, 0x01, 0xFE,
    ];
    let decode = |id: &str| definitions.value(id).unwrap().decode(&answer);
    assert_eq!(decode("EX_PACK_V"), Ok(Decoded::Number(375.0)));
    assert_eq!(decode("EX_PACK_I"), Ok(Decoded::Number(-12.0)));
    assert_eq!(decode("EX_CELL_T"), Ok(Decoded::Number(25.0)));
    assert_eq!(decode("EX_ODO"), Ok(Decoded::Number(123_456.0)));
    assert_eq!(decode("EX_FLAG"), Ok(Decoded::Number(1.0)));
    assert_eq!(decode("EX_RAW"), Ok(Decoded::Number(-2.0)));

    let state = definitions.value("EX_CHG_STATE").unwrap();
    assert_eq!(
        state.decode(&[0x61, 0x04, 0x00, 0x01]),
        Ok(Decoded::Label {
            raw: 1,
            label: "CHARGING".into()
        })
    );
    assert_eq!(
        state.decode(&[0x61, 0x04, 0x00, 0x00]),
        Ok(Decoded::Label {
            raw: 0,
            label: "IDLE".into()
        })
    );
    assert_eq!(
        state.decode(&[0x61, 0x04, 0x00, 0x07]),
        Err(DecodeError::NoLabel { raw: 7 })
    );

    let speed = definitions.value("EX_RPM").unwrap();
    assert_eq!(
        speed.decode(&[0x41, 0x0C, 0x1A, 0xF8]),
        Ok(Decoded::Number(1726.0))
    );
}

#[test]
fn the_null_bounds_mean_no_value() {
    let definitions = imported().definitions;
    let temperature = definitions.value("EX_CELL_T").unwrap();
    let mut answer = vec![0x62, 0x1E, 0x3B, 0, 0, 0, 0, 0x00];
    // Raw 0 is -40, the `nullmin`.
    assert_eq!(temperature.decode(&answer), Ok(Decoded::NotAvailable));
    answer[7] = 0x01;
    assert_eq!(temperature.decode(&answer), Ok(Decoded::Number(-39.0)));

    // Raw 0x7FFF scales to 1636.35, beyond `max`; held to `max` it meets `nullmax`.
    let current = definitions.value("EX_PACK_I").unwrap();
    assert_eq!(
        current.decode(&[0x62, 0x1E, 0x3B, 0, 0, 0x7F, 0xFF]),
        Ok(Decoded::NotAvailable)
    );
}

#[test]
fn a_value_the_reference_decoder_would_clamp_is_an_error_here() {
    // 0x0FA0 is 4000, a quarter of a volt each: 1000 V against a `max` of 500.
    let definitions = imported().definitions;
    assert_eq!(
        definitions
            .value("EX_PACK_V")
            .unwrap()
            .decode(&[0x62, 0x1E, 0x3B, 0x0F, 0xA0]),
        Err(DecodeError::OutOfRange {
            value: 1000.0,
            min: Some(0.0),
            max: Some(500.0)
        })
    );
    // A signed signal without `min` has a minimum of zero in OBDb.
    let fmt = json!({ "len": 8, "max": 100, "sign": true, "unit": "scalar" });
    assert_eq!(
        decode(fmt, &[0xFF]),
        Err(DecodeError::OutOfRange {
            value: -1.0,
            min: Some(0.0),
            max: Some(100.0)
        })
    );
}

#[test]
fn model_year_filters_are_kept() {
    let definitions = imported().definitions;
    let years = |id: &str| definitions.value(id).unwrap().model_years.clone();
    assert_eq!(years("EX_PACK_V"), None, "dbgfilter is not a filter");

    let from = years("EX_CHG_STATE").unwrap();
    assert!(from.includes(2017) && !from.includes(2016));

    let gap = years("EX_RPM").unwrap();
    for (year, included) in [
        (2013, true),
        (2014, true),
        (2015, false),
        (2016, true),
        (2017, false),
        (2018, true),
        (2019, false),
        (2020, true),
    ] {
        assert_eq!(gap.includes(year), included, "{year}");
    }
}

#[test]
fn commands_that_would_write_are_skipped_and_reported() {
    // Clear codes, session control, security access, write by identifier, I/O control,
    // routine control.
    for service in ["04", "10", "14", "27", "2E", "2F", "31"] {
        let reason = skip_reason(json!({ "cmd": { service: "1234" } }), plain_fmt());
        assert_eq!(
            reason,
            SkipReason::NotReadOnly {
                service: u8::from_str_radix(service, 16).unwrap()
            }
        );
        assert!(reason.is_write_capable());
    }
    // A write hidden beside a read is still a write.
    assert_eq!(
        skip_reason(
            json!({ "cmd": { "22": "1234", "2E": "1234" } }),
            plain_fmt()
        ),
        SkipReason::NotReadOnly { service: 0x2E }
    );
}

#[test]
fn commands_that_need_a_session_change_are_skipped_and_reported() {
    for field in ["din", "dout"] {
        let reason = skip_reason(json!({ field: "03" }), plain_fmt());
        assert_eq!(reason, SkipReason::NeedsDiagnosticSession);
        assert!(reason.is_write_capable());
    }
    let mut signalset: Value = serde_json::from_str(SIGNALSET).unwrap();
    signalset["diagnosticLevel"] = json!("03");
    let result = import(&signalset.to_string(), &origin()).unwrap();
    assert!(result.definitions.values.is_empty());
    assert!(result.definitions.control_units.is_empty());
    assert_eq!(result.report.skipped.len(), 3);
    assert_eq!(result.report.write_capable().count(), 3);
}

#[test]
fn a_mixed_signalset_loads_the_reads_and_reports_the_rest() {
    let mut signalset: Value = serde_json::from_str(SIGNALSET).unwrap();
    let commands = signalset["commands"].as_array_mut().unwrap();
    commands.push(json!({
        "hdr": "7E5", "rax": "7ED", "cmd": {"2E": "1E3B"}, "freq": 1,
        "signals": [{ "id": "EX_WRITE", "name": "Write", "fmt": plain_fmt() }]
    }));
    commands.push(json!({
        "hdr": "7E5", "rax": "7ED", "cmd": {"22": "F1A0"}, "din": "03", "freq": 1,
        "signals": [{ "id": "EX_SESSION", "name": "Session", "fmt": plain_fmt() }]
    }));
    let result = import(&signalset.to_string(), &origin()).unwrap();
    assert_eq!(result.report.commands, 5);
    assert_eq!(result.definitions.values.len(), 8);
    assert!(result.definitions.value("EX_WRITE").is_none());
    assert!(result.definitions.value("EX_SESSION").is_none());
    let reported: Vec<_> = result
        .report
        .write_capable()
        .map(|skipped| skipped.item.as_str())
        .collect();
    assert_eq!(
        reported,
        ["command 7E5.7ED.2E1E3B", "command 7E5.7ED.22F1A0"]
    );
    // No request in the result names anything but a read-only service.
    for value in &result.definitions.values {
        assert!(obdkit_defs::service::is_read_only(value.request.service()));
    }
    let text = result.report.to_string();
    assert!(text.starts_with("8 values imported from 5 commands, 2 entries skipped\n"));
    assert!(text
        .contains("skipped command 7E5.7ED.2E1E3B: service 0x2E is not on the read-only list\n"));
}

#[test]
fn read_only_services_outside_the_schema_are_skipped() {
    for service in ["09", "19", "1A"] {
        assert_eq!(
            skip_reason(json!({ "cmd": { service: "02" } }), plain_fmt()),
            SkipReason::UnsupportedService(service.into())
        );
    }
}

#[test]
fn tester_present_is_not_read_only() {
    assert_eq!(
        skip_reason(json!({ "cmd": { "3E": "00" } }), plain_fmt()),
        SkipReason::NotReadOnly { service: 0x3E }
    );
}

#[test]
fn addressing_this_crate_does_not_model_is_skipped() {
    assert_eq!(
        skip_reason(json!({ "eax": "2A" }), plain_fmt()),
        SkipReason::ExtendedAddressing
    );
    for (command, what) in [
        (json!({ "pri": "18" }), "has `pri`"),
        (json!({ "tst": "F1" }), "has `tst`"),
        (json!({ "baud": 10400, "proto": "14230" }), "has `baud`"),
        (
            json!({ "init": { "lo": 25, "hi": 25 }, "proto": "14230" }),
            "has `init`",
        ),
        (json!({ "proto": "9141-2" }), "proto \"9141-2\""),
        (
            json!({ "proto": "15765-4-29bit" }),
            "proto \"15765-4-29bit\"",
        ),
        (json!({ "hdr": "DA10" }), "hdr DA10"),
    ] {
        assert_eq!(
            skip_reason(command, plain_fmt()),
            SkipReason::UnsupportedBus(what.into())
        );
    }
}

#[test]
fn unknown_fields_are_skipped_not_ignored() {
    assert_eq!(
        skip_reason(json!({ "mask": "FF" }), plain_fmt()),
        SkipReason::UnknownField("mask".into())
    );
    assert_eq!(
        skip_reason(
            json!({}),
            json!({ "len": 8, "max": 255, "unit": "scalar", "shift": 2 })
        ),
        SkipReason::UnknownField("fmt.shift".into())
    );
    assert_eq!(
        skip_reason(
            json!({ "filter": { "from": 2015, "except": [2016] } }),
            plain_fmt()
        ),
        SkipReason::UnknownField("filter.except".into())
    );
    let signalset = json!({ "commands": [{
        "hdr": "7E5", "rax": "7ED", "cmd": {"22": "1234"}, "freq": 1,
        "signals": [
            { "id": "A", "name": "A", "fmt": plain_fmt(), "transform": "x * 2" },
            { "id": "B", "name": "B", "fmt": { "len": 8, "map": { "1": { "value": "ON", "raw": 2 } } } },
            { "id": "C", "name": "C", "fmt": plain_fmt() }
        ]
    }]});
    let result = import(&signalset.to_string(), &origin()).unwrap();
    let ids: Vec<_> = result
        .definitions
        .values
        .iter()
        .map(|v| v.id.as_str())
        .collect();
    assert_eq!(
        ids,
        ["C"],
        "one bad signal does not take its neighbours with it"
    );
    let reasons: Vec<_> = result
        .report
        .skipped
        .iter()
        .map(|s| (s.item.as_str(), &s.reason))
        .collect();
    assert_eq!(
        reasons,
        [
            ("signal A", &SkipReason::UnknownField("transform".into())),
            (
                "signal B",
                &SkipReason::UnknownField("fmt.map.1.raw".into())
            ),
        ]
    );
}

#[test]
fn an_unknown_top_level_field_refuses_the_whole_signalset() {
    let mut signalset: Value = serde_json::from_str(SIGNALSET).unwrap();
    signalset["overrides"] = json!([]);
    assert_eq!(
        import(&signalset.to_string(), &origin()),
        Err(ImportError::NotASignalset(
            "unknown top-level field `overrides`".into()
        ))
    );
}

#[test]
fn things_that_are_not_signalsets_are_refused() {
    assert!(matches!(import("{", &origin()), Err(ImportError::Json(_))));
    for text in [
        "[]",
        "{}",
        r#"{"commands": {}}"#,
        r#"{"commands": [], "ecu": {}}"#,
    ] {
        assert!(
            matches!(import(text, &origin()), Err(ImportError::NotASignalset(_))),
            "{text}"
        );
    }
    for ecu in [
        json!([1]),
        json!([{ "hdr": "7E5" }]),
        json!([{ "hdr": "7E5", "type": "x", "kind": 1 }]),
    ] {
        let text = json!({ "commands": [], "ecu": ecu }).to_string();
        assert!(
            matches!(import(&text, &origin()), Err(ImportError::NotASignalset(_))),
            "{text}"
        );
    }
    // An empty signalset is a signalset.
    let empty = import(r#"{"commands": []}"#, &origin()).unwrap();
    assert!(empty.definitions.values.is_empty());
}

#[test]
fn units_that_are_not_numbers_or_not_known_are_skipped() {
    for unit in ["ascii", "hex"] {
        assert_eq!(
            skip_reason(
                json!({}),
                json!({ "len": 32, "max": 4294967295u64, "unit": unit })
            ),
            SkipReason::NotANumber(unit.into())
        );
    }
    assert_eq!(
        skip_reason(
            json!({}),
            json!({ "len": 8, "max": 255, "unit": "furlongs" })
        ),
        SkipReason::UnknownUnit("furlongs".into())
    );
}

#[test]
fn an_enumeration_with_scaling_is_skipped() {
    let map = json!({ "0": "OFF", "1": "ON" });
    for (field, value) in [
        ("mul", json!(2)),
        ("div", json!(2)),
        ("add", json!(1)),
        ("sign", json!(true)),
        ("blsb", json!(true)),
        ("nullmin", json!(0)),
        ("nullmax", json!(1)),
    ] {
        let mut fmt = json!({ "len": 8, "map": map });
        fmt[field] = value;
        assert_eq!(
            skip_reason(json!({}), fmt),
            SkipReason::AmbiguousEnumeration,
            "{field}"
        );
    }
    // A sign or byte order that is switched off changes nothing.
    let fmt = json!({ "len": 8, "map": map, "sign": false, "blsb": false });
    assert_eq!(
        decode(fmt, &[0x01]),
        Ok(Decoded::Label {
            raw: 1,
            label: "ON".into()
        })
    );
}

#[test]
fn a_byte_swap_on_a_field_that_is_not_whole_bytes_is_skipped() {
    for (bix, len) in [(4, 16), (0, 12), (8, 9)] {
        let fmt = json!({ "bix": bix, "len": len, "blsb": true, "max": 65535, "unit": "scalar" });
        assert_eq!(skip_reason(json!({}), fmt), SkipReason::UnalignedByteSwap);
    }
}

#[test]
fn a_filter_the_reference_decoder_reads_as_every_year_is_skipped() {
    assert_eq!(
        skip_reason(
            json!({ "filter": { "from": 2016, "to": 2016 } }),
            plain_fmt()
        ),
        SkipReason::AmbiguousModelYears
    );
}

#[test]
fn malformed_entries_are_skipped_with_the_reason() {
    let malformed = |command: Value, fmt: Value| match skip_reason(command, fmt) {
        SkipReason::Malformed(problem) => problem,
        other => panic!("expected malformed, got {other:?}"),
    };
    for command in [
        json!({ "hdr": "7E" }),
        json!({ "hdr": "XYZ" }),
        json!({ "hdr": "FFF" }),
        json!({ "hdr": 2021 }),
        json!({ "rax": "18DAF110" }),
        json!({ "rax": 2029 }),
        json!({ "cmd": {} }),
        json!({ "cmd": "221234" }),
        json!({ "cmd": { "22": "12" } }),
        json!({ "cmd": { "22": "123456" } }),
        json!({ "cmd": { "22": 1234 } }),
        json!({ "cmd": { "21": "1234" } }),
        json!({ "cmd": { "01": "0C", "22": "1234" } }),
        json!({ "cmd": { "service": "1234" } }),
        json!({ "filter": { "years": [] } }),
        json!({ "filter": { "from": "2015" } }),
        json!({ "filter": { "from": -1 } }),
        json!({ "filter": [2015] }),
        json!({ "signals": [] }),
        json!({ "signals": {} }),
    ] {
        malformed(command, plain_fmt());
    }
    for fmt in [
        json!({ "max": 255, "unit": "scalar" }),
        json!({ "len": 0, "max": 255, "unit": "scalar" }),
        json!({ "len": 65, "max": 255, "unit": "scalar" }),
        json!({ "len": 8.5, "max": 255, "unit": "scalar" }),
        json!({ "len": "8", "max": 255, "unit": "scalar" }),
        json!({ "len": 8, "bix": -8, "max": 255, "unit": "scalar" }),
        json!({ "len": 8, "unit": "scalar" }),
        json!({ "len": 8, "max": 255 }),
        json!({ "len": 8, "max": "255", "unit": "scalar" }),
        json!({ "len": 8, "max": 255, "unit": 1 }),
        json!({ "len": 8, "max": 255, "unit": "scalar", "sign": 1 }),
        json!({ "len": 8, "max": 255, "unit": "scalar", "blsb": "yes" }),
        json!({ "len": 8, "max": 255, "unit": "scalar", "mul": "2" }),
        json!({ "len": 8, "max": 255, "unit": "scalar", "nullmax": null }),
        json!({ "len": 8, "map": {} }),
        json!({ "len": 8, "map": [] }),
        json!({ "len": 8, "map": { "01": "ON" } }),
        json!({ "len": 8, "map": { "0x1": "ON" } }),
        json!({ "len": 8, "map": { "-1": "ON" } }),
        json!({ "len": 8, "map": { "256": "ON" } }),
        json!({ "len": 8, "map": { "1": 1 } }),
        json!({ "len": 8, "map": { "1": { "description": "On" } } }),
        json!({ "len": 8, "map": { "1": "" } }),
    ] {
        malformed(json!({}), fmt);
    }
    assert_eq!(
        malformed(
            json!({}),
            json!({ "len": 8, "max": 255, "unit": "scalar", "div": 0 })
        ),
        "`div` is zero"
    );
    let signal = |signal: Value| {
        let text = json!({ "commands": [{
            "hdr": "7E5", "cmd": {"22": "1234"}, "freq": 1, "signals": [signal]
        }]})
        .to_string();
        let result = import(&text, &origin()).unwrap();
        assert!(result.definitions.values.is_empty());
        assert!(matches!(
            result.report.skipped[0].reason,
            SkipReason::Malformed(_)
        ));
    };
    signal(json!({ "name": "No id", "fmt": plain_fmt() }));
    signal(json!({ "id": "NO_NAME", "fmt": plain_fmt() }));
    signal(json!({ "id": "NO_FMT", "name": "No format" }));
    signal(json!({ "id": "", "name": "Empty id", "fmt": plain_fmt() }));
    signal(json!({ "id": "DESC", "name": "Description", "description": 1, "fmt": plain_fmt() }));
    signal(json!("EX_PACK_V"));
    let text = json!({ "commands": ["7E5"] }).to_string();
    let result = import(&text, &origin()).unwrap();
    assert_eq!(result.report.skipped[0].item, "command number 1");
}

#[test]
fn a_repeated_signal_id_is_imported_once() {
    let mut signalset: Value = serde_json::from_str(SIGNALSET).unwrap();
    let again = signalset["commands"][2].clone();
    signalset["commands"].as_array_mut().unwrap().push(again);
    let result = import(&signalset.to_string(), &origin()).unwrap();
    assert_eq!(result.definitions.values.len(), 8);
    assert_eq!(result.report.skipped.len(), 1);
    assert_eq!(result.report.skipped[0].item, "signal EX_RPM");
    assert_eq!(result.report.skipped[0].reason, SkipReason::DuplicateId);
}

#[test]
fn computed_signals_are_reported_as_not_imported() {
    let mut signalset: Value = serde_json::from_str(SIGNALSET).unwrap();
    signalset["synthetics"] = json!([{
        "id": "EX_POWER", "name": "Power", "path": "Battery", "max": 1, "unit": "scalar",
        "formula": { "op": "ratio", "a": "EX_PACK_V", "b": "EX_PACK_I" }
    }]);
    signalset["signalGroups"] = json!([{ "id": "G", "matchingRegex": "EX_.*" }]);
    let result = import(&signalset.to_string(), &origin()).unwrap();
    assert_eq!(result.definitions.values.len(), 8);
    assert_eq!(result.report.skipped.len(), 1);
    assert_eq!(result.report.skipped[0].item, "synthetic EX_POWER");
    assert_eq!(result.report.skipped[0].reason, SkipReason::Computed);
    assert!(!result.report.skipped[0].reason.is_write_capable());
}

#[test]
fn the_origin_must_be_complete() {
    let with = |change: fn(&mut Origin)| {
        let mut origin = origin();
        change(&mut origin);
        import(SIGNALSET, &origin)
    };
    for result in [
        with(|origin| origin.name = String::new()),
        with(|origin| origin.reference = " ".into()),
        with(|origin| origin.licence = String::new()),
        with(|origin| origin.retrieved = "today".into()),
        with(|origin| origin.retrieved = String::new()),
    ] {
        assert!(matches!(result, Err(ImportError::Invalid(_))), "{result:?}");
    }
}

#[test]
fn every_skip_reason_says_what_it_is() {
    for (reason, text) in [
        (SkipReason::NeedsDiagnosticSession, "session"),
        (SkipReason::ExtendedAddressing, "extended"),
        (SkipReason::UnsupportedBus("hdr DA10".into()), "DA10"),
        (SkipReason::UnknownField("mask".into()), "mask"),
        (SkipReason::NotANumber("hex".into()), "hex"),
        (SkipReason::UnknownUnit("furlongs".into()), "furlongs"),
        (SkipReason::UnsupportedService("19".into()), "19"),
        (SkipReason::AmbiguousEnumeration, "enumeration"),
        (SkipReason::UnalignedByteSwap, "whole bytes"),
        (SkipReason::AmbiguousModelYears, "model year"),
        (SkipReason::DuplicateId, "already"),
        (SkipReason::Computed, "computed"),
        (
            SkipReason::UnsafeCharacter {
                field: "name".into(),
                character: '\u{1B}',
            },
            "`name` holds the character U+001B",
        ),
        (
            SkipReason::SharedResponseId {
                response_id: 0x77A,
                request_id: 0x710,
            },
            "answers from 77A, as the control unit at 710",
        ),
        (
            SkipReason::Malformed("`div` is zero".into()),
            "`div` is zero",
        ),
    ] {
        assert!(reason.to_string().contains(text), "{reason}");
    }
}

#[test]
fn a_write_is_reported_as_a_write_whatever_else_is_wrong_with_the_command() {
    for command in [
        // An unknown field beside it.
        json!({ "hdr": "7E0", "rax": "7E8", "cmd": { "2E": "1234" }, "foo": 1 }),
        // A malformed service before it.
        json!({ "cmd": { "1": "x", "2E": "1234" } }),
        json!({ "cmd": { "zz": "x", "2E": "1234" } }),
        // Everything else wrong at once.
        json!({ "hdr": "nowhere", "rax": 5, "eax": "2A", "proto": "9141-2", "filter": 3,
                "cmd": { "22": "1234", "2E": 7 }, "signals": [] }),
    ] {
        let reason = skip_reason(command.clone(), plain_fmt());
        assert_eq!(
            reason,
            SkipReason::NotReadOnly { service: 0x2E },
            "{command}"
        );
        assert!(reason.is_write_capable());
    }
    // A service written loosely is still read as the service it is.
    for (key, service) in [("4", 0x04), ("0x2E", 0x2E), (" 2e ", 0x2E), ("0X31", 0x31)] {
        assert_eq!(
            skip_reason(json!({ "cmd": { key: "1234" }, "foo": 1 }), plain_fmt()),
            SkipReason::NotReadOnly { service },
            "{key}"
        );
    }
    // The same for a session change.
    let reason = skip_reason(
        json!({ "din": "03", "foo": 1, "cmd": { "1": "x" } }),
        plain_fmt(),
    );
    assert_eq!(reason, SkipReason::NeedsDiagnosticSession);
    // With nothing that writes, the other problems are reported as themselves.
    assert_eq!(
        skip_reason(json!({ "cmd": { "22": "1234" }, "foo": 1 }), plain_fmt()),
        SkipReason::UnknownField("foo".into())
    );
    assert!(matches!(
        skip_reason(json!({ "cmd": { "1": "x", "22": "1234" } }), plain_fmt()),
        SkipReason::Malformed(_)
    ));
}

#[test]
fn commands_for_identifiers_the_driver_refuses_are_skipped_and_reported() {
    let outside = |id: &str| format!("{id} is outside the diagnostic identifier range 700 to 7FF");
    let functional = "7DF is the functional address, not one control unit".to_owned();
    for (command, problem) in [
        (json!({ "hdr": "123", "rax": "456" }), outside("123")),
        (json!({ "hdr": "000", "rax": "001" }), outside("000")),
        (json!({ "hdr": "6F1", "rax": "7E8" }), outside("6F1")),
        (json!({ "hdr": "7E0", "rax": "612" }), outside("612")),
        (json!({ "hdr": "7DF", "rax": "7E8" }), functional.clone()),
        (json!({ "hdr": "7E0", "rax": "7DF" }), functional.clone()),
        (
            json!({ "hdr": "7E5", "rax": "7E5" }),
            "the request and response identifiers are the same".to_owned(),
        ),
    ] {
        let reason = skip_reason(command, plain_fmt());
        assert_eq!(reason, SkipReason::NotAControlUnitAddress(problem));
        assert!(!reason.is_write_capable());
        assert!(reason
            .to_string()
            .starts_with("not the address of one control unit: "));
    }
    // Without `rax`, the request identifier alone is checked.
    for hdr in ["123", "7DF"] {
        let text = json!({ "commands": [{
            "hdr": hdr, "cmd": {"22": "1234"}, "freq": 1,
            "signals": [{ "id": "SIG", "name": "Signal", "fmt": plain_fmt() }]
        }]})
        .to_string();
        let result = import(&text, &origin()).unwrap();
        assert!(result.definitions.values.is_empty());
        assert!(result.definitions.control_units.is_empty());
        assert!(matches!(
            result.report.skipped[0].reason,
            SkipReason::NotAControlUnitAddress(_)
        ));
    }
}

#[test]
fn a_bit_position_past_the_end_of_the_number_range_skips_only_that_signal() {
    let scaled = |bix: u64| json!({ "bix": bix, "len": 8, "max": 255, "unit": "scalar" });
    let signalset = json!({ "commands": [{
        "hdr": "7E5", "rax": "7ED", "cmd": {"22": "1234"}, "freq": 1,
        "signals": [
            { "id": "FAR", "name": "Far", "fmt": scaled(4294967295) },
            { "id": "FAR_MAP", "name": "Far", "fmt": { "bix": 4294967290u64, "len": 8, "map": { "1": "ON" } } },
            { "id": "TOO_FAR", "name": "Too far", "fmt": scaled(4294967296) },
            { "id": "EDGE", "name": "Edge", "fmt": scaled(4294967287) },
            { "id": "NEAR", "name": "Near", "fmt": plain_fmt() }
        ]
    }]});
    let result = import(&signalset.to_string(), &origin()).unwrap();
    let ids: Vec<_> = result
        .definitions
        .values
        .iter()
        .map(|value| value.id.as_str())
        .collect();
    assert_eq!(ids, ["EDGE", "NEAR"]);
    let skipped: Vec<_> = result
        .report
        .skipped
        .iter()
        .map(|skipped| skipped.item.as_str())
        .collect();
    assert_eq!(skipped, ["signal FAR", "signal FAR_MAP", "signal TOO_FAR"]);
    for skipped in &result.report.skipped {
        assert!(
            matches!(skipped.reason, SkipReason::Malformed(_)),
            "{skipped:?}"
        );
    }
    // The one at the edge imports and decodes to an error, since no answer is that long.
    assert!(matches!(
        result.definitions.values[0].decode(&[0x62, 0x12, 0x34, 0x00]),
        Err(DecodeError::TooShort { .. })
    ));
}

#[test]
fn a_signalset_with_a_repeated_key_is_refused() {
    let text = r#"{"commands": [{"hdr": "7E5", "cmd": {"2E": "1234"}, "cmd": {"22": "1234"}, "freq": 1, "signals": []}]}"#;
    assert!(matches!(
        import(text, &origin()),
        Err(ImportError::Json(message)) if message.contains("appears twice")
    ));
}

#[test]
fn of_two_signals_with_one_id_the_first_is_kept_and_the_second_reported() {
    let signalset = json!({ "commands": [
        { "hdr": "7E5", "rax": "7ED", "cmd": {"22": "1111"}, "freq": 1, "filter": { "to": 2016 },
          "signals": [{ "id": "SAME", "name": "First", "fmt": plain_fmt() }] },
        { "hdr": "7E5", "rax": "7ED", "cmd": {"22": "2222"}, "freq": 1, "filter": { "from": 2017 },
          "signals": [{ "id": "SAME", "name": "Second", "fmt": plain_fmt() }] }
    ]});
    let result = import(&signalset.to_string(), &origin()).unwrap();
    assert_eq!(result.definitions.values.len(), 1);
    let kept = result.definitions.value("SAME").unwrap();
    assert_eq!(kept.name, "First");
    assert_eq!(kept.request.bytes(), [0x22, 0x11, 0x11]);
    assert_eq!(result.report.skipped.len(), 1);
    assert_eq!(result.report.skipped[0].item, "signal SAME");
    assert_eq!(result.report.skipped[0].reason, SkipReason::DuplicateId);
    assert!(result.report.to_string().contains("skipped signal SAME: "));
}

#[test]
fn an_enumeration_ignores_min_max_and_unit() {
    let fmt = json!({ "len": 8, "min": 5, "max": 6, "unit": "volts", "map": { "1": "ON" } });
    assert_eq!(
        decode(fmt, &[0x01]),
        Ok(Decoded::Label {
            raw: 1,
            label: "ON".into()
        })
    );
}

#[test]
fn ecu_entries_for_a_model_year_or_an_extended_address_name_nothing() {
    let signalset = json!({
        "ecu": [
            { "hdr": "7E5", "filter": { "from": 2020 }, "type": "battery" },
            { "hdr": "7E5", "eax": "2A", "type": "tpms" },
            { "hdr": "123", "type": "gateway" }
        ],
        "commands": [{
            "hdr": "7E5", "rax": "7ED", "cmd": {"22": "1234"}, "freq": 1,
            "signals": [{ "id": "SIG", "name": "Signal", "fmt": plain_fmt() }]
        }]
    });
    let result = import(&signalset.to_string(), &origin()).unwrap();
    assert_eq!(result.definitions.control_units[0].name, "Control unit 7E5");
}

/// Whether `text` can be printed as it stands: nothing in it breaks a line, drives a
/// terminal or changes the direction of text.
fn prints_as_written(text: &str) -> bool {
    !text.chars().any(|character| {
        character.is_control()
            || matches!(
                character,
                '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{2028}' | '\u{2029}'
                    | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
    })
}

/// Whether a report is its summary line and one line for each of `skipped` entries, each
/// of which prints as written.
fn one_line_per_entry(report: &str, skipped: usize) -> bool {
    report.lines().count() == skipped + 1
        && report.split('\n').all(prints_as_written)
        && report.ends_with('\n')
}

fn unsafe_character(field: &str, character: char) -> SkipReason {
    SkipReason::UnsafeCharacter {
        field: field.into(),
        character,
    }
}

#[test]
fn a_signal_with_a_control_character_in_its_text_is_skipped_and_its_neighbours_kept() {
    let signalset = json!({ "commands": [{
        "hdr": "7E5", "rax": "7ED", "cmd": {"22": "1234"}, "freq": 1,
        "signals": [
            { "id": "A", "name": "Volts\nvalue FAKE", "fmt": plain_fmt() },
            { "id": "B", "name": "B", "description": "one\r\ntwo", "fmt": plain_fmt() },
            { "id": "C\u{1B}[2J", "name": "C", "fmt": plain_fmt() },
            { "id": "D", "name": "D", "fmt": { "len": 8, "map": { "1": "ON\u{202E}" } } },
            { "id": "E", "name": "E", "fmt": { "len": 8, "map": {
                "1": { "value": "ON", "description": "a\tb" } } } },
            { "id": "F", "name": "F", "fmt": { "len": 8, "max": 255, "unit": "volts\u{7}" } },
            { "id": "G", "name": "G", "path": "Battery\u{2028}", "fmt": plain_fmt() },
            { "id": "H", "name": "H", "fmt": plain_fmt(), "extra\n": 1 },
            { "id": "KEPT", "name": "Kept", "fmt": plain_fmt() }
        ]
    }]});
    let result = import(&signalset.to_string(), &origin()).unwrap();
    let ids: Vec<_> = result
        .definitions
        .values
        .iter()
        .map(|value| value.id.as_str())
        .collect();
    assert_eq!(ids, ["KEPT"]);
    let reasons: Vec<_> = result
        .report
        .skipped
        .iter()
        .map(|skipped| (skipped.item.as_str(), skipped.reason.clone()))
        .collect();
    assert_eq!(
        reasons,
        [
            ("signal A", unsafe_character("name", '\n')),
            ("signal B", unsafe_character("description", '\r')),
            (
                "command 7E5.7ED.221234 signal number 3",
                unsafe_character("id", '\u{1B}')
            ),
            ("signal D", unsafe_character("fmt.map.1", '\u{202E}')),
            ("signal E", unsafe_character("fmt.map.1.description", '\t')),
            ("signal F", unsafe_character("fmt.unit", '\u{7}')),
            ("signal G", unsafe_character("path", '\u{2028}')),
            ("signal H", unsafe_character("<key>", '\n')),
        ]
    );
    let report = result.report.to_string();
    assert!(
        one_line_per_entry(&report, 8),
        "the report repeats a character it refused: {report:?}"
    );
    assert!(report.contains(
        "skipped signal A: `name` holds the character U+000A, which is not allowed there"
    ));
    Definitions::from_json(&result.definitions.to_json().unwrap()).unwrap();
}

#[test]
fn a_command_with_a_control_character_is_skipped_and_named_by_its_position() {
    for (command, field, character) in [
        (json!({ "hdr": "7E5\n" }), "hdr", '\n'),
        (json!({ "rax": "7ED\u{1B}" }), "rax", '\u{1B}'),
        (json!({ "proto": "15765-4-11bit\r" }), "proto", '\r'),
        (json!({ "mask\n": "FF" }), "<key>", '\n'),
        (json!({ "cmd": { "22": "12\n34" } }), "cmd.22", '\n'),
        (
            json!({ "cmd": { "2\u{202E}2": "1234" } }),
            "cmd.<key>",
            '\u{202E}',
        ),
        (
            json!({ "filter": { "fr\tom": 2015 } }),
            "filter.<key>",
            '\t',
        ),
        (
            json!({ "dbgfilter": { "note": "a\nb" } }),
            "dbgfilter.note",
            '\n',
        ),
    ] {
        let text = one_signal(command.clone(), plain_fmt());
        let result = import(&text, &origin()).unwrap();
        assert!(result.definitions.values.is_empty(), "{command}");
        assert_eq!(result.report.skipped.len(), 1, "{command}");
        let skipped = &result.report.skipped[0];
        assert_eq!(
            skipped.reason,
            unsafe_character(field, character),
            "{command}"
        );
        assert!(prints_as_written(&skipped.item), "{:?}", skipped.item);
        assert!(
            one_line_per_entry(&result.report.to_string(), 1),
            "{command}"
        );
    }
    // Text in the label of a command is what names it in the report.
    let result = import(
        &one_signal(json!({ "hdr": "7E5\n" }), plain_fmt()),
        &origin(),
    )
    .unwrap();
    assert_eq!(result.report.skipped[0].item, "command number 1");
    let result = import(
        &one_signal(json!({ "mask\n": "FF" }), plain_fmt()),
        &origin(),
    )
    .unwrap();
    assert_eq!(result.report.skipped[0].item, "command 7E5.7ED.221234");
}

#[test]
fn a_command_that_would_write_is_reported_as_a_write_despite_a_control_character() {
    let reason = skip_reason(
        json!({ "cmd": { "2E": "12\n34" }, "hdr": "7E5\u{1B}" }),
        plain_fmt(),
    );
    assert_eq!(reason, SkipReason::NotReadOnly { service: 0x2E });
    let reason = skip_reason(json!({ "cmd": { "2E\n": "1234" } }), plain_fmt());
    assert_eq!(reason, SkipReason::NotReadOnly { service: 0x2E });
    let reason = skip_reason(json!({ "din": "a\nb" }), plain_fmt());
    assert_eq!(reason, SkipReason::NeedsDiagnosticSession);

    let text = one_signal(json!({ "cmd": { "2E\n": "1234" } }), plain_fmt());
    let result = import(&text, &origin()).unwrap();
    assert_eq!(result.report.write_capable().count(), 1);
    assert_eq!(result.report.skipped[0].item, "command number 1");
    assert!(one_line_per_entry(&result.report.to_string(), 1));
}

#[test]
fn control_characters_outside_the_commands_refuse_the_signalset_or_name_by_position() {
    let mut signalset: Value = serde_json::from_str(SIGNALSET).unwrap();
    signalset["over\u{1B}rides"] = json!([]);
    let error = import(&signalset.to_string(), &origin()).unwrap_err();
    assert_eq!(
        error,
        ImportError::NotASignalset(
            "a top-level field name holds the character U+001B, which is not allowed there".into()
        )
    );

    for (field, bad, path) in [
        ("type", "battery\nvalue FAKE", "type"),
        ("hdr", "7E5\r", "hdr"),
        ("ty\u{202E}pe", "battery", "<key>"),
    ] {
        let mut signalset: Value = serde_json::from_str(SIGNALSET).unwrap();
        signalset["ecu"][0][field] = json!(bad);
        let error = import(&signalset.to_string(), &origin()).unwrap_err();
        assert!(
            matches!(&error, ImportError::NotASignalset(message)
                if message.starts_with(&format!("`{path}` of an `ecu` entry holds the character U+"))),
            "{error:?}"
        );
        assert!(prints_as_written(&error.to_string()), "{error:?}");
    }

    let mut signalset: Value = serde_json::from_str(SIGNALSET).unwrap();
    signalset["synthetics"] = json!([{ "id": "EX\nPOWER" }, { "id": "EX_OTHER" }]);
    let result = import(&signalset.to_string(), &origin()).unwrap();
    let items: Vec<_> = result
        .report
        .skipped
        .iter()
        .map(|skipped| skipped.item.as_str())
        .collect();
    assert_eq!(items, ["synthetic number 1", "synthetic EX_OTHER"]);

    // Fields the importer does not read are not a reason to refuse anything.
    let mut signalset: Value = serde_json::from_str(SIGNALSET).unwrap();
    signalset["notice"] = json!("Line one.\nLine two.");
    signalset["signalGroups"] = json!([{ "id": "G", "name": "a\tb" }]);
    let result = import(&signalset.to_string(), &origin()).unwrap();
    assert_eq!(result.report.skipped, []);
    assert_eq!(result.definitions.values.len(), 8);
}

#[test]
fn an_origin_with_a_control_character_is_refused() {
    let with = |change: fn(&mut Origin)| {
        let mut origin = origin();
        change(&mut origin);
        import(SIGNALSET, &origin)
    };
    for (result, field) in [
        (with(|origin| origin.name = "OBDb\nExample".into()), "name"),
        (
            with(|origin| origin.reference = "https://example.org/\u{1B}[2J".into()),
            "reference",
        ),
        (
            with(|origin| origin.licence = "CC-BY-SA-4.0\r".into()),
            "licence",
        ),
        (
            with(|origin| origin.retrieved = "2026-03-04\n".into()),
            "retrieved",
        ),
    ] {
        let error = result.unwrap_err();
        assert!(
            matches!(&error, ImportError::Invalid(DefinitionError::UnsafeCharacter {
                entry, field: found, ..
            }) if entry == "source `obdb`" && found == field),
            "{field}: {error:?}"
        );
        assert!(prints_as_written(&error.to_string()), "{error:?}");
    }
}

#[test]
fn ordinary_text_in_any_script_is_imported_as_it_stands() {
    let signalset = json!({
        "ecu": [{ "hdr": "7E5", "rax": "7ED", "type": "Batterie (Hochvolt)" }],
        "commands": [{
            "hdr": "7E5", "rax": "7ED", "cmd": {"22": "1234"}, "freq": 1,
            "signals": [
                { "id": "A", "name": "Kühlmitteltemperatur", "description": "Température d'eau, ±1 °C",
                  "fmt": plain_fmt() },
                { "id": "B", "name": "バッテリー電圧", "fmt": { "len": 8, "map": {
                    "0": "AUS", "1": { "value": "LÄDT", "description": "شحن" } } } }
            ]
        }]
    });
    let mut origin = origin();
    origin.name = "OBDb Beispiel (Škoda)".into();
    let result = import(&signalset.to_string(), &origin).unwrap();
    assert_eq!(result.report.skipped, []);
    let definitions = result.definitions;
    assert_eq!(definitions.title, "OBDb Beispiel (Škoda)");
    assert_eq!(definitions.control_units[0].name, "Batterie (Hochvolt)");
    assert_eq!(definitions.values[0].name, "Kühlmitteltemperatur");
    assert_eq!(
        definitions.values[0].description.as_deref(),
        Some("Température d'eau, ±1 °C")
    );
    assert_eq!(definitions.values[1].name, "バッテリー電圧");
    let Interpretation::Enumeration { labels } = &definitions.values[1].interpretation else {
        panic!("enumeration");
    };
    assert_eq!(labels[&1].label, "LÄDT");
    assert_eq!(labels[&1].description.as_deref(), Some("شحن"));
}

#[test]
fn a_command_answered_from_an_identifier_another_unit_has_is_skipped_and_the_first_kept() {
    let signalset = json!({ "commands": [
        { "hdr": "710", "rax": "77A", "cmd": {"22": "1111"}, "freq": 1,
          "signals": [{ "id": "FIRST", "name": "First", "fmt": plain_fmt() }] },
        { "hdr": "711", "rax": "77A", "cmd": {"22": "2222"}, "freq": 1,
          "signals": [
              { "id": "SECOND", "name": "Second", "fmt": plain_fmt() },
              { "id": "THIRD", "name": "Third", "fmt": plain_fmt() }
          ] },
        { "hdr": "710", "rax": "77A", "cmd": {"22": "3333"}, "freq": 1,
          "signals": [{ "id": "FOURTH", "name": "Fourth", "fmt": plain_fmt() }] }
    ]});
    let result = import(&signalset.to_string(), &origin()).unwrap();
    let ids: Vec<_> = result
        .definitions
        .values
        .iter()
        .map(|value| value.id.as_str())
        .collect();
    assert_eq!(ids, ["FIRST", "FOURTH"]);
    assert_eq!(result.definitions.control_units.len(), 1);
    assert_eq!(result.definitions.control_units[0].request_id, 0x710);
    assert_eq!(result.report.skipped.len(), 1);
    assert_eq!(result.report.skipped[0].item, "command 711.77A.222222");
    assert_eq!(
        result.report.skipped[0].reason,
        SkipReason::SharedResponseId {
            response_id: 0x77A,
            request_id: 0x710
        }
    );
    assert!(!result.report.skipped[0].reason.is_write_capable());
    assert!(result.report.to_string().contains(
        "skipped command 711.77A.222222: answers from 77A, as the control unit at 710 that \
         was already imported does"
    ));
    Definitions::from_json(&result.definitions.to_json().unwrap()).unwrap();
}

#[test]
fn a_response_identifier_is_only_taken_by_a_command_that_imported_something() {
    // Nothing of the first command is imported, so it defines no control unit.
    let signalset = json!({ "commands": [
        { "hdr": "710", "rax": "77A", "cmd": {"22": "1111"}, "freq": 1,
          "signals": [{ "id": "FIRST", "name": "First", "fmt": { "len": 8, "unit": "hex" } }] },
        { "hdr": "711", "rax": "77A", "cmd": {"22": "2222"}, "freq": 1,
          "signals": [{ "id": "SECOND", "name": "Second", "fmt": plain_fmt() }] }
    ]});
    let result = import(&signalset.to_string(), &origin()).unwrap();
    assert_eq!(result.definitions.values.len(), 1);
    assert_eq!(result.definitions.control_units.len(), 1);
    assert_eq!(result.definitions.control_units[0].request_id, 0x711);
    assert_eq!(result.report.skipped.len(), 1);
    assert_eq!(
        result.report.skipped[0].reason,
        SkipReason::NotANumber("hex".into())
    );
}

#[test]
fn commands_for_different_units_and_for_one_unit_stated_two_ways_are_all_imported() {
    let signalset = json!({ "commands": [
        { "hdr": "710", "rax": "77A", "cmd": {"22": "1111"}, "freq": 1,
          "signals": [{ "id": "A", "name": "A", "fmt": plain_fmt() }] },
        { "hdr": "711", "rax": "77B", "cmd": {"22": "1111"}, "freq": 1,
          "signals": [{ "id": "B", "name": "B", "fmt": plain_fmt() }] },
        { "hdr": "710", "cmd": {"22": "2222"}, "freq": 1,
          "signals": [{ "id": "C", "name": "C", "fmt": plain_fmt() }] },
        { "hdr": "712", "cmd": {"22": "2222"}, "freq": 1,
          "signals": [{ "id": "D", "name": "D", "fmt": plain_fmt() }] }
    ]});
    let result = import(&signalset.to_string(), &origin()).unwrap();
    assert_eq!(result.report.skipped, []);
    assert_eq!(result.definitions.values.len(), 4);
    let units: Vec<_> = result
        .definitions
        .control_units
        .iter()
        .map(|unit| unit.id.as_str())
        .collect();
    assert_eq!(units, ["710", "710-77A", "711-77B", "712"]);
}

#[test]
fn a_signal_whose_id_holds_a_character_that_cannot_be_seen_is_skipped() {
    let signalset = json!({ "commands": [{
        "hdr": "7E5", "rax": "7ED", "cmd": {"22": "1234"}, "freq": 1,
        "signals": [
            { "id": "A\u{200B}", "name": "A", "fmt": plain_fmt() },
            { "id": "B", "name": "B", "description": "a\u{206A}b", "fmt": plain_fmt() },
            { "id": "C", "name": "\u{200B}", "fmt": plain_fmt() },
            { "id": "D", "name": "D", "fmt": { "len": 8, "map": { "1": "\u{FEFF}" } } },
            { "id": "E", "name": "E", "fmt": { "len": 8, "max": 255, "unit": "volts\u{200B}" } },
            { "id": "KEPT", "name": "می\u{200C}خواهم", "description": "soft\u{00AD}hyphen",
              "fmt": { "len": 8, "map": { "1": "a\u{200D}b" } } }
        ]
    }]});
    let result = import(&signalset.to_string(), &origin()).unwrap();
    assert_eq!(result.definitions.values.len(), 1);
    let kept = &result.definitions.values[0];
    assert_eq!(kept.id, "KEPT");
    assert_eq!(kept.name, "می\u{200C}خواهم");
    assert_eq!(kept.description.as_deref(), Some("soft\u{00AD}hyphen"));
    let reasons: Vec<_> = result
        .report
        .skipped
        .iter()
        .map(|skipped| (skipped.item.as_str(), skipped.reason.clone()))
        .collect();
    assert_eq!(
        reasons,
        [
            (
                "command 7E5.7ED.221234 signal number 1",
                unsafe_character("id", '\u{200B}')
            ),
            ("signal B", unsafe_character("description", '\u{206A}')),
            (
                "signal C",
                SkipReason::Malformed("`name` is not a string with text in it".into())
            ),
            (
                "signal D",
                SkipReason::Malformed("map entry 1 has an empty label".into())
            ),
            ("signal E", unsafe_character("fmt.unit", '\u{200B}')),
        ]
    );
    Definitions::from_json(&result.definitions.to_json().unwrap()).unwrap();

    // The same in what names a command.
    let text = one_signal(json!({ "hdr": "7E5\u{200B}" }), plain_fmt());
    let result = import(&text, &origin()).unwrap();
    assert_eq!(result.report.skipped[0].item, "command number 1");
    assert_eq!(
        result.report.skipped[0].reason,
        unsafe_character("hdr", '\u{200B}')
    );
}
