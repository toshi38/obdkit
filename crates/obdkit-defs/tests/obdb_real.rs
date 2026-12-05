//! Runs the importer over real OBDb signalsets, when there are any.
//!
//! OBDb data is not kept in the tracked tree. Signalsets fetched into
//! `local/data/obdb/<repository>/default.json` (ignored by git) are picked up here. With
//! none there the test passes without doing anything.

use obdkit_defs::obdb::{import, Origin};
use obdkit_defs::Definitions;
use std::path::Path;

#[test]
fn real_signalsets_import_into_valid_definitions() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../local/data/obdb");
    let Ok(entries) = std::fs::read_dir(&root) else {
        eprintln!("no signalsets under {}, nothing to check", root.display());
        return;
    };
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
        let result = import(&text, &origin).unwrap_or_else(|error| panic!("{repository}: {error}"));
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
            // Decoding answers of every short length returns, with a value or an error.
            for length in 0..80 {
                let mut response = value.request.bytes();
                response[0] += 0x40;
                response.extend(std::iter::repeat_n(0xA5, length));
                let _ = value.decode(&response);
            }
        }
    }
}
