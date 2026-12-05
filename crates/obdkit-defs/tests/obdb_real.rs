//! Runs the importer over real OBDb signalsets, when asked to.
//!
//! OBDb data is not kept in the tracked tree, so this does nothing unless
//! `OBDKIT_OBDB_SIGNALSETS` names a directory holding `<repository>/default.json` files:
//!
//! ```sh
//! OBDKIT_OBDB_SIGNALSETS=local/data/obdb cargo test -p obdkit-defs --test obdb_real -- --nocapture
//! ```
//!
//! A relative path is taken from the workspace root.

use obdkit_defs::obdb::{import, Origin};
use obdkit_defs::{ByteOrder, DecodeError, Decoded, Definitions, Interpretation, ValueDefinition};
use std::path::{Path, PathBuf};

/// An answer to the value's request whose data is `length` bytes of `fill`.
fn answer(value: &ValueDefinition, fill: u8, length: usize) -> Vec<u8> {
    let mut response = value.request.bytes();
    response[0] += 0x40;
    response.extend(std::iter::repeat_n(fill, length));
    response
}

/// Checks what a value decodes to when every data bit is 0 and when every data bit is 1,
/// against the definition's own arithmetic. Returns whether a number came out.
fn check_extremes(value: &ValueDefinition) -> bool {
    let bytes = (value.bits.offset as usize + value.bits.length as usize).div_ceil(8);
    let mut gave_a_number = false;
    for fill in [0x00u8, 0xFF] {
        let ones = fill == 0xFF;
        let result = value.decode(&answer(value, fill, bytes));
        match &value.interpretation {
            Interpretation::Scaled { mul, div, add, .. } => {
                // All zeros is 0. All ones is -1 when signed, and the largest number of
                // that width when not. The byte order makes no difference to either.
                let raw = match (ones, value.bits.signed) {
                    (false, _) => 0.0,
                    (true, true) => -1.0,
                    (true, false) => (u64::MAX >> (64 - value.bits.length)) as f64,
                };
                let expected = raw * mul / div + add;
                match result {
                    Ok(Decoded::Number(number)) => {
                        assert_eq!(number, expected, "{}", value.id);
                        gave_a_number = true;
                    }
                    Ok(Decoded::NotAvailable) => {}
                    Err(DecodeError::OutOfRange { value: number, .. }) => {
                        assert_eq!(number, expected, "{}", value.id)
                    }
                    other => panic!("{}: {other:?}", value.id),
                }
            }
            Interpretation::Enumeration { labels } => {
                assert_eq!(value.bits.byte_order, ByteOrder::Big);
                let raw = if ones {
                    u64::MAX >> (64 - value.bits.length)
                } else {
                    0
                };
                match result {
                    Ok(Decoded::Label { raw: found, label }) => {
                        assert_eq!(found, raw, "{}", value.id);
                        assert_eq!(label, labels[&raw].label, "{}", value.id);
                    }
                    Err(DecodeError::NoLabel { raw: found }) => {
                        assert_eq!(found, raw, "{}", value.id);
                        assert!(!labels.contains_key(&raw), "{}", value.id);
                    }
                    other => panic!("{}: {other:?}", value.id),
                }
            }
        }
        // One byte less is too short, whatever the bytes are.
        assert!(
            matches!(
                value.decode(&answer(value, fill, bytes - 1)),
                Err(DecodeError::TooShort { .. })
            ),
            "{}",
            value.id
        );
    }
    gave_a_number
}

#[test]
fn real_signalsets_import_into_valid_definitions() {
    let Some(root) = std::env::var_os("OBDKIT_OBDB_SIGNALSETS") else {
        eprintln!("OBDKIT_OBDB_SIGNALSETS is not set, no real signalsets checked");
        return;
    };
    let mut root = PathBuf::from(root);
    if root.is_relative() {
        root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(root);
    }
    let entries = std::fs::read_dir(&root).unwrap_or_else(|error| {
        panic!(
            "OBDKIT_OBDB_SIGNALSETS: cannot read {}: {error}",
            root.display()
        )
    });

    let mut checked = 0;
    let mut numbers = 0;
    let mut refused = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path().join("default.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let repository = entry.file_name().to_string_lossy().into_owned();
        let origin = Origin {
            name: format!("OBDb {repository}"),
            reference: format!("https://github.com/OBDb/{repository}"),
            licence: "CC-BY-SA-4.0".into(),
            retrieved: "2026-01-01".into(),
        };
        // A signalset this importer refuses is reported at the end, after the others
        // have been checked.
        let result = match import(&text, &origin) {
            Ok(result) => result,
            Err(error) => {
                refused.push(format!("{repository}: {error}"));
                continue;
            }
        };
        let definitions = &result.definitions;
        eprintln!(
            "{repository}: {} values on {} control units from {} commands, {} skipped",
            result.report.values,
            definitions.control_units.len(),
            result.report.commands,
            result.report.skipped.len()
        );
        for skipped in &result.report.skipped {
            eprintln!("  skipped {}: {}", skipped.item, skipped.reason);
        }

        let written = definitions.to_json().unwrap();
        assert_eq!(&Definitions::from_json(&written).unwrap(), definitions);
        for value in &definitions.values {
            assert!(obdkit_defs::service::is_read_only(value.request.service()));
            if check_extremes(value) {
                numbers += 1;
            }
        }
        checked += 1;
    }
    assert!(
        refused.is_empty(),
        "signalsets the importer refused:\n{}",
        refused.join("\n")
    );
    assert!(checked > 0, "no signalsets under {}", root.display());
    assert!(numbers > 0, "no value decoded to a number");
}
