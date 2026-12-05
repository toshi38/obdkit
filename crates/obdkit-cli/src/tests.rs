//! The whole tool against a scripted adapter: what each command sends, what it prints in
//! both formats, what it masks, and what it says when something fails.

use crate::device::Device;
use crate::failure::Failure;
use crate::fake::{engine, Fake, Log, DEFINITIONS};
use crate::privacy::Privacy;
use crate::run;
use obdkit_diag::Transport;
use obdkit_stn::{CanId, CanTarget, Fault, Identity, Message, Protocol, ReadRequest};
use serde_json::{json, Value as Json};
use std::cell::RefCell;
use std::ffi::OsString;
use std::io::Write;
use std::rc::Rc;

/// Seventeen characters shaped like a vehicle identification number that end in letters,
/// which the numbers of real vehicles do not.
const FAKE_VIN: &[u8; 17] = b"ZZZFAKEFAKEFAKEZZ";
const HS: [&str; 2] = ["--protocol", "hs-can-500"];
const ENGINE: [&str; 4] = ["--request", "7E0", "--response", "7E8"];

fn functional() -> CanTarget {
    CanTarget::obd_functional()
}

/// The adapter handed to the tool, still reachable by the test afterwards.
struct Shared(Rc<RefCell<Fake>>);

impl Transport for Shared {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        self.0.borrow_mut().request(target, request)
    }
}

impl Device for Shared {
    fn identity(&mut self) -> obdkit_stn::error::Result<Identity> {
        self.0.borrow_mut().identity()
    }

    fn voltage(&mut self) -> obdkit_stn::error::Result<f32> {
        self.0.borrow_mut().voltage()
    }

    fn protocol_description(&mut self) -> obdkit_stn::error::Result<String> {
        self.0.borrow_mut().protocol_description()
    }

    fn set_protocol(&mut self, protocol: Protocol) -> obdkit_stn::error::Result<()> {
        self.0.borrow_mut().set_protocol(protocol)
    }

    fn set_response_timeout(&mut self, milliseconds: u16) -> obdkit_stn::error::Result<()> {
        self.0.borrow_mut().set_response_timeout(milliseconds)
    }
}

/// Standard error: kept as text, and each finished line is put in the log the adapter
/// writes to, so a test can see what was said before what was sent.
struct Stderr {
    text: Vec<u8>,
    logged: usize,
    log: Log,
}

impl Write for Stderr {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.text.extend_from_slice(bytes);
        while let Some(length) = self.text[self.logged..]
            .iter()
            .position(|byte| *byte == b'\n')
        {
            let line = String::from_utf8_lossy(&self.text[self.logged..self.logged + length]);
            self.log.borrow_mut().push(format!("stderr: {line}"));
            self.logged += length + 1;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Outcome {
    code: u8,
    stdout: String,
    stderr: String,
    /// Standard error and the adapter's doings, in order.
    log: Vec<String>,
    /// Whether the adapter was opened, and with which port and baud rate.
    opened: Option<(Option<String>, u32)>,
    /// Every request sent, with the identifier it went to.
    sent: Vec<(u32, Vec<u8>)>,
}

impl Outcome {
    fn json(&self) -> Json {
        serde_json::from_str(&self.stdout).expect("standard output is JSON")
    }

    /// Where the first line holding `needle` is in the log.
    fn at(&self, needle: &str) -> usize {
        self.log
            .iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("`{needle}` is not in {:#?}", self.log))
    }
}

/// Runs the tool with `words` against `fake`, and checks that every request the fake
/// expected was made.
fn obdkit(words: &[&str], fake: Fake) -> Outcome {
    let log = Rc::clone(&fake.log);
    let fake = Rc::new(RefCell::new(fake));
    let mut opened = None;
    let mut stdout = Vec::new();
    let mut stderr = Stderr {
        text: Vec::new(),
        logged: 0,
        log: Rc::clone(&log),
    };
    let code = run(
        words.iter().map(OsString::from),
        |port: Option<&str>, baud: u32, _: &Privacy| {
            opened = Some((port.map(str::to_owned), baud));
            Ok(Shared(Rc::clone(&fake)))
        },
        &mut stdout,
        &mut stderr,
    );
    let fake = fake.borrow();
    fake.finish();
    let log = log.borrow().clone();
    Outcome {
        code,
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr.text).unwrap(),
        log,
        opened,
        sent: fake
            .sent
            .iter()
            .map(|(target, bytes)| (target.request_id().raw(), bytes.clone()))
            .collect(),
    }
}

fn with<'w>(words: &[&'w str], more: &[&'w str]) -> Vec<&'w str> {
    words.iter().chain(more).copied().collect()
}

/// A message: `head`, then `text`, then `fill` zero bytes.
fn message(head: &[u8], text: &[u8], fill: usize) -> Vec<u8> {
    let mut bytes = head.to_vec();
    bytes.extend_from_slice(text);
    bytes.extend(std::iter::repeat_n(0, fill));
    bytes
}

/// A definitions file on disk, removed when dropped.
struct TempFile(std::path::PathBuf);

impl TempFile {
    fn new(name: &str, text: &str) -> TempFile {
        let path =
            std::env::temp_dir().join(format!("obdkit-cli-{}-{name}.json", std::process::id()));
        std::fs::write(&path, text).unwrap();
        TempFile(path)
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// ---- adapter

#[test]
fn adapter_prints_the_identity_with_the_serial_number_masked() {
    let outcome = obdkit(
        &["adapter", "--port", "/dev/fake", "--baud", "9600"],
        Fake::new(),
    );
    assert_eq!(outcome.code, 0);
    assert_eq!(
        outcome.stdout,
        "Device:    OBDLink EX r0.0.0\n\
         Firmware:  STN2232 v0.0.0 [2000.01.01]\n\
         Serial #:  *********\n\
         Voltage:   12.3 V\n\
         Protocol:  ISO 15765-4 (CAN 11/500)\n"
    );
    assert!(outcome.stderr.contains("identifiers are masked"));
    assert!(outcome.stderr.contains("--show-identifiers"));
    assert_eq!(outcome.opened, Some((Some("/dev/fake".into()), 9600)));
    // Nothing is sent to a vehicle and no protocol is selected.
    assert!(outcome.sent.is_empty());
    assert!(!outcome.log.iter().any(|line| line.starts_with("select ")));
    assert!(!outcome.stderr.contains("obdkit:"));
}

#[test]
fn adapter_prints_the_serial_number_in_full_when_asked_and_says_where_to_keep_it() {
    let outcome = obdkit(&["adapter", "--show-identifiers", "--json"], Fake::new());
    assert_eq!(outcome.code, 0);
    assert_eq!(
        outcome.json(),
        json!({
            "command": "adapter",
            "device": "OBDLink EX r0.0.0",
            "firmware": "STN2232 v0.0.0 [2000.01.01]",
            "serial": "FAKE-0001",
            "voltage": 12.34,
            "adapter_protocol": "ISO 15765-4 (CAN 11/500)",
            "strays": [],
            "identifiers_masked": false,
        })
    );
    assert!(outcome.stderr.contains("printed in full"));
    assert!(outcome.stderr.contains("local/"));
    assert!(!outcome.stderr.contains("are masked"));
    assert_eq!(outcome.opened, Some((None, 115_200)));
}

#[test]
fn adapter_json_masks_the_serial_number_and_says_so() {
    let outcome = obdkit(&["adapter", "--json"], Fake::new());
    let json = outcome.json();
    assert_eq!(json["serial"], "*********");
    assert_eq!(json["identifiers_masked"], true);
    assert!(!outcome.stdout.contains("FAKE-0001"));
}

#[test]
fn adapter_reports_a_failure_of_the_adapter() {
    let mut fake = Fake::new();
    fake.identity = Err(obdkit_stn::Error::Timeout {
        command: "STDI".into(),
    });
    let outcome = obdkit(&["adapter"], fake);
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.stdout, "");
    assert!(outcome
        .stderr
        .starts_with("error: timeout: the adapter did not finish `STDI`"));
}

// ---- OBD

#[test]
fn obd_pids_asks_each_announced_range_and_lists_every_control_unit() {
    let fake = Fake::new()
        .on(
            functional(),
            &[0x01, 0x00],
            &[
                (0x7E8, &[0x41, 0x00, 0xBE, 0x1F, 0xA8, 0x13]),
                (0x7E9, &[0x41, 0x00, 0x80, 0x00, 0x00, 0x00]),
            ],
        )
        .on(
            functional(),
            &[0x01, 0x20],
            &[(0x7E8, &[0x41, 0x20, 0x80, 0x00, 0x00, 0x00])],
        );
    let outcome = obdkit(&with(&["obd-pids"], &HS), fake);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.stdout,
        "Supported PIDs (service 01)\n  \
           7E8: 01 03 04 05 06 07 0C 0D 0E 0F 10 11 13 15 1C 1F 21 (17 supported)\n  \
           7E9: 01 (1 supported)\n"
    );
    assert_eq!(
        outcome.sent,
        [(0x7DF, vec![0x01, 0x00]), (0x7DF, vec![0x01, 0x20])]
    );
    assert_eq!(
        outcome.stderr,
        "obdkit: protocol hs-can-500: high speed CAN (pins 6 and 14), 500 kbps, 11-bit \
         identifiers\n\
         obdkit: requests go to the OBD functional address 7DF; answers are taken from 7E8 \
         to 7EF\n"
    );
}

#[test]
fn the_protocol_and_the_target_are_announced_before_anything_is_sent() {
    let fake = Fake::new().on(
        functional(),
        &[0x01, 0x00],
        &[(0x7E8, &[0x41, 0x00, 0x00, 0x00, 0x00, 0x00])],
    );
    let outcome = obdkit(&with(&["obd-pids", "--timeout", "750"], &HS), fake);
    assert_eq!(outcome.code, 0);
    let said_protocol = outcome.at("stderr: obdkit: protocol hs-can-500");
    let said_target = outcome.at("stderr: obdkit: requests go to");
    let selected = outcome.at("select HsCan500Kbps");
    let timeout = outcome.at("timeout 750");
    let sent = outcome.at("request 7DF");
    assert!(said_protocol < said_target && said_target < selected);
    assert!(selected < timeout && timeout < sent);
}

#[test]
fn obd_pids_in_json() {
    let fake = Fake::new().on(
        functional(),
        &[0x01, 0x00],
        &[
            (0x7E8, &[0x41, 0x00, 0x80, 0x10, 0x00, 0x00]),
            (0x7E9, &[0x41, 0x00, 0x80]),
        ],
    );
    let outcome = obdkit(&with(&["obd-pids", "--json"], &HS), fake);
    assert_eq!(outcome.code, 1);
    assert_eq!(
        outcome.json(),
        json!({
            "command": "obd-pids",
            "protocol": "hs-can-500",
            "results": [
                { "control_unit": "7E8", "result": ["01", "0C"] },
                {
                    "control_unit": "7E9",
                    "error": "service 01: 1 data bytes where exactly 4 are required \
                              (received: 41 00 80)",
                },
            ],
            "strays": [],
            "identifiers_masked": false,
        })
    );
    assert!(outcome.stderr.ends_with("error: 1 of 2 reads failed\n"));
}

#[test]
fn obd_data_reads_each_pid_once_and_prints_values_with_units() {
    let fake = Fake::new()
        .on(
            functional(),
            &[0x01, 0x0C],
            &[(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8])],
        )
        .on(
            functional(),
            &[0x01, 0x0D],
            &[(0x7E8, &[0x41, 0x0D, 0x2D]), (0x7E9, &[0x7F, 0x01, 0x12])],
        )
        .on(functional(), &[0x01, 0x04], &[(0x7E8, &[0x41, 0x04, 0x64])])
        .on(
            functional(),
            &[0x01, 0xA6],
            &[(0x7E8, &[0x41, 0xA6, 0x00, 0x01, 0x02, 0x03])],
        )
        .on(functional(), &[0x01, 0x1C], &[]);
    let outcome = obdkit(
        &with(&["obd-data", "0C", "0D", "04", "A6", "1C"], &HS),
        fake,
    );
    assert_eq!(
        outcome.stdout,
        "PID 0C (Engine speed)\n  \
           7E8: 1726 rpm\n\
         PID 0D (Vehicle speed)\n  \
           7E8: 45 km/h\n  \
           7E9: error: service 01: negative response, sub-function not supported (0x12)\n\
         PID 04 (Calculated engine load)\n  \
           7E8: 39.22 %\n\
         PID A6\n  \
           7E8: 00 01 02 03 (not decoded)\n\
         PID 1C\n  \
           no answer\n"
    );
    assert_eq!(outcome.code, 1);
    assert!(outcome.stderr.ends_with("error: 2 of 6 reads failed\n"));
    let sent: Vec<Vec<u8>> = outcome
        .sent
        .iter()
        .map(|(_, bytes)| bytes.clone())
        .collect();
    assert_eq!(
        sent,
        [
            [0x01, 0x0C],
            [0x01, 0x0D],
            [0x01, 0x04],
            [0x01, 0xA6],
            [0x01, 0x1C]
        ]
    );
    assert!(outcome.sent.iter().all(|(id, _)| *id == 0x7DF));
}

#[test]
fn obd_data_in_json_with_the_monitor_status() {
    let fake = Fake::new()
        .on(
            functional(),
            &[0x01, 0x0C],
            &[(0x7E8, &[0x41, 0x0C, 0x1A, 0xF9])],
        )
        .on(
            functional(),
            &[0x01, 0x01],
            &[(0x7E8, &[0x41, 0x01, 0x82, 0x07, 0x01, 0x01])],
        );
    let outcome = obdkit(&with(&["obd-data", "0C", "01", "--json"], &HS), fake);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.json(),
        json!({
            "command": "obd-data",
            "protocol": "hs-can-500",
            "data": [
                {
                    "pid": "0C",
                    "name": "Engine speed",
                    "results": [
                        { "control_unit": "7E8", "result": { "value": 1726.25, "unit": "rpm" } },
                    ],
                },
                {
                    "pid": "01",
                    "name": "Monitor status since codes cleared",
                    "results": [{
                        "control_unit": "7E8",
                        "result": {
                            "malfunction_indicator_on": true,
                            "stored_codes": 2,
                            "ignition": "spark",
                            "monitors": [
                                { "monitor": "Misfire", "complete": true },
                                { "monitor": "FuelSystem", "complete": true },
                                { "monitor": "ComprehensiveComponents", "complete": true },
                                { "monitor": "Catalyst", "complete": false },
                            ],
                        },
                    }],
                },
            ],
            "strays": [],
            "identifiers_masked": false,
        })
    );
}

#[test]
fn obd_data_prints_the_monitor_status_as_text() {
    let fake = Fake::new().on(
        functional(),
        &[0x01, 0x01],
        &[(0x7E8, &[0x41, 0x01, 0x00, 0x08, 0x00, 0x00])],
    );
    let outcome = obdkit(&with(&["obd-data", "01"], &HS), fake);
    assert_eq!(
        outcome.stdout,
        "PID 01 (Monitor status since codes cleared)\n  \
           7E8: malfunction indicator off, 0 stored codes, compression ignition; \
         monitors: none\n"
    );
}

#[test]
fn obd_codes_reads_stored_pending_and_permanent_codes() {
    let fake = Fake::new()
        .on(
            functional(),
            &[0x03],
            &[(0x7E8, &[0x43, 0x02, 0x01, 0x33, 0x04, 0x20])],
        )
        .on(functional(), &[0x07], &[(0x7E8, &[0x47, 0x00])])
        .on(functional(), &[0x0A], &[]);
    let outcome = obdkit(&with(&["obd-codes"], &HS), fake);
    assert_eq!(
        outcome.stdout,
        "Stored trouble codes (service 03)\n  \
           7E8: P0133 P0420\n\
         Pending trouble codes (service 07)\n  \
           7E8: none\n\
         Permanent trouble codes (service 0A)\n  \
           no answer\n"
    );
    assert_eq!(outcome.code, 1);
    assert!(outcome.stderr.ends_with("error: 1 of 3 reads failed\n"));
    assert_eq!(
        outcome.sent,
        [
            (0x7DF, vec![0x03]),
            (0x7DF, vec![0x07]),
            (0x7DF, vec![0x0A])
        ]
    );
}

#[test]
fn obd_codes_reads_only_the_kinds_asked_for_and_prints_json() {
    let fake = Fake::new().on(functional(), &[0x0A], &[(0x7E8, &[0x4A, 0x01, 0xC1, 0x00])]);
    let outcome = obdkit(&with(&["obd-codes", "permanent", "--json"], &HS), fake);
    assert_eq!(outcome.code, 0);
    assert_eq!(
        outcome.json(),
        json!({
            "command": "obd-codes",
            "protocol": "hs-can-500",
            "codes": [{
                "kind": "permanent",
                "service": "0A",
                "results": [{ "control_unit": "7E8", "result": ["U0100"] }],
            }],
            "strays": [],
            "identifiers_masked": false,
        })
    );
}

/// The four requests of `obd-info`, answered by the engine control unit.
fn vehicle_information() -> Fake {
    Fake::new()
        .on(
            functional(),
            &[0x09, 0x02],
            &[(0x7E8, &message(&[0x49, 0x02, 0x01], FAKE_VIN, 0))],
        )
        .on(
            functional(),
            &[0x09, 0x04],
            &[(0x7E8, &message(&[0x49, 0x04, 0x01], b"CAL-0001", 8))],
        )
        .on(
            functional(),
            &[0x09, 0x06],
            &[(0x7E8, &[0x49, 0x06, 0x01, 0x12, 0x34, 0x56, 0x78])],
        )
        .on(
            functional(),
            &[0x09, 0x0A],
            &[(
                0x7E8,
                &message(&[0x49, 0x0A, 0x01], b"ECM-EngineControl", 3),
            )],
        )
}

#[test]
fn obd_info_masks_the_vin_after_its_first_three_characters() {
    let outcome = obdkit(&with(&["obd-info"], &HS), vehicle_information());
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.stdout,
        "Vehicle identification number\n  \
           7E8: ZZZ**************\n\
         Calibration identifications\n  \
           7E8: CAL-0001\n\
         Calibration verification numbers\n  \
           7E8: 12345678\n\
         ECU names\n  \
           7E8: ECM-EngineControl\n"
    );
    assert!(outcome.stderr.contains("note: identifiers are masked"));
    let sent: Vec<Vec<u8>> = outcome
        .sent
        .iter()
        .map(|(_, bytes)| bytes.clone())
        .collect();
    assert_eq!(
        sent,
        [[0x09, 0x02], [0x09, 0x04], [0x09, 0x06], [0x09, 0x0A]]
    );
}

#[test]
fn obd_info_prints_the_vin_in_full_only_when_asked() {
    let vin = std::str::from_utf8(FAKE_VIN).unwrap();
    let masked = obdkit(&with(&["obd-info", "--json"], &HS), vehicle_information());
    assert!(!masked.stdout.contains(vin) && !masked.stderr.contains(vin));
    assert_eq!(
        masked.json(),
        json!({
            "command": "obd-info",
            "protocol": "hs-can-500",
            "vin": [{ "control_unit": "7E8", "result": "ZZZ**************" }],
            "calibration_ids": [{ "control_unit": "7E8", "result": ["CAL-0001"] }],
            "calibration_verification_numbers":
                [{ "control_unit": "7E8", "result": ["12345678"] }],
            "ecu_names": [{ "control_unit": "7E8", "result": "ECM-EngineControl" }],
            "strays": [],
            "identifiers_masked": true,
        })
    );

    let args = with(&["obd-info", "--show-identifiers"], &HS);
    let shown = obdkit(&args, vehicle_information());
    assert!(shown.stdout.contains(&format!("  7E8: {vin}\n")));
    assert!(shown.stderr.contains("keep saved output under local/"));
    let shown = obdkit(&with(&args, &["--json"]), vehicle_information());
    assert_eq!(shown.json()["vin"][0]["result"], vin);
    assert_eq!(shown.json()["identifiers_masked"], false);
}

#[test]
fn a_vin_inside_an_error_or_a_message_set_aside_is_masked_too() {
    let vin = std::str::from_utf8(FAKE_VIN).unwrap();
    let hex_of_fourth = format!("{:02X} {:02X}", FAKE_VIN[3], FAKE_VIN[4]);
    // Two items where one is allowed, and the answer once more for another type.
    let twice = message(&message(&[0x49, 0x02, 0x02], FAKE_VIN, 0), FAKE_VIN, 0);
    let stray = message(&[0x49, 0x02, 0x01], FAKE_VIN, 0);
    let fake = || {
        Fake::new()
            .on(functional(), &[0x09, 0x02], &[(0x7E8, &twice)])
            .on(functional(), &[0x09, 0x04], &[(0x7E8, &stray)])
            .on(functional(), &[0x09, 0x06], &[])
            .on(functional(), &[0x09, 0x0A], &[])
    };
    for json in [false, true] {
        let mut args = with(&["obd-info"], &HS);
        if json {
            args.push("--json");
        }
        let outcome = obdkit(&args, fake());
        assert_eq!(outcome.code, 1);
        for text in [&outcome.stdout, &outcome.stderr] {
            assert!(!text.contains(vin), "{text}");
            assert!(!text.contains(&hex_of_fourth), "{text}");
        }
        assert!(outcome.stdout.contains("5A 5A 5A ** **"));
        assert!(outcome
            .stdout
            .contains("2 data items where there must be 1"));
        assert!(outcome.stderr.contains("note: identifiers are masked"));
    }
}

#[test]
fn obd_requests_go_to_the_29_bit_functional_address_on_a_29_bit_protocol() {
    let target = CanTarget::obd_functional_29bit();
    let fake = Fake::new().on(target, &[0x03], &[(0x18DA_F110, &[0x43, 0x00])]);
    let outcome = obdkit(
        &["obd-codes", "stored", "--protocol", "hs-can-250-29bit"],
        fake,
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.stdout,
        "Stored trouble codes (service 03)\n  18DAF110: none\n"
    );
    assert_eq!(outcome.sent, [(0x18DB_33F1, vec![0x03])]);
    assert!(outcome.stderr.contains("250 kbps, 29-bit identifiers"));
    assert!(outcome
        .stderr
        .contains("OBD functional address 18DB33F1; answers are taken from 18DAF100 to 18DAF1FF"));
    assert!(outcome.log.contains(&"select HsCan250Kbps29Bit".to_owned()));
}

#[test]
fn messages_set_aside_are_printed() {
    let fake = Fake::new().on(
        functional(),
        &[0x01, 0x0D],
        &[
            (0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
            (0x7E8, &[0x41, 0x0D, 0x2D]),
        ],
    );
    let outcome = obdkit(&with(&["obd-data", "0D"], &HS), fake);
    assert_eq!(outcome.code, 0);
    assert!(outcome.stdout.ends_with(
        "  7E8: 45 km/h\n\
         Set aside (messages that do not answer what was asked)\n  \
           7E8: 41 0C 1A F8\n"
    ));
    let fake = Fake::new().on(
        functional(),
        &[0x01, 0x0D],
        &[
            (0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
            (0x7E8, &[0x41, 0x0D, 0x2D]),
        ],
    );
    let outcome = obdkit(&with(&["obd-data", "0D", "--json"], &HS), fake);
    assert_eq!(
        outcome.json()["strays"],
        json!([{ "control_unit": "7E8", "message": "41 0C 1A F8" }])
    );
}

// ---- UDS

#[test]
fn uds_data_reads_each_identifier_from_the_control_unit_and_masks_identifiers() {
    let fake = Fake::new()
        .on(
            engine(),
            &[0x22, 0xF1, 0x87],
            &[(0x7E8, &message(&[0x62, 0xF1, 0x87], b"PART-0001", 0))],
        )
        .on(
            engine(),
            &[0x22, 0xF1, 0x90],
            &[(0x7E8, &message(&[0x62, 0xF1, 0x90], FAKE_VIN, 0))],
        )
        .on(
            engine(),
            &[0x22, 0x02, 0x00],
            &[(0x7E8, &[0x62, 0x02, 0x00, 0x01, 0x02])],
        )
        .on(
            engine(),
            &[0x22, 0xF1, 0x8C],
            &[(0x7E8, &[0x62, 0xF1, 0x8C, 0x00, 0x2A])],
        )
        .on(
            engine(),
            &[0x22, 0xF1, 0x00],
            &[(0x7E8, &[0x7F, 0x22, 0x31])],
        );
    let args = with(
        &with(
            &["uds-data", "F187", "F190", "0200", "F18C", "F100"],
            &ENGINE,
        ),
        &HS,
    );
    let outcome = obdkit(&args, fake);
    assert_eq!(
        outcome.stdout,
        "Control unit at 7E0, answering from 7E8\n  \
           F187: 50 41 52 ** ** ** ** ** **  \"PAR******\"\n  \
           F190: 5A 5A 5A ** ** ** ** ** ** ** ** ** ** ** ** ** **  \"ZZZ**************\"\n  \
           0200: 01 02\n  \
           F18C: ** **\n  \
           F100: error: service 22: negative response, request out of range (0x31)\n"
    );
    assert_eq!(outcome.code, 1);
    assert!(outcome
        .stderr
        .contains("obdkit: requests go to the control unit at 7E0; answers are taken from 7E8\n"));
    assert!(outcome.stderr.contains("note: identifiers are masked"));
    assert!(outcome.stderr.ends_with("error: 1 of 5 reads failed\n"));
    assert!(outcome.sent.iter().all(|(id, _)| *id == 0x7E0));
}

#[test]
fn uds_data_in_json_in_full() {
    let fake = Fake::new()
        .on(
            engine(),
            &[0x22, 0xF1, 0x90],
            &[(0x7E8, &message(&[0x62, 0xF1, 0x90], FAKE_VIN, 0))],
        )
        .on(engine(), &[0x22, 0x02, 0x00], &[]);
    let args = with(
        &with(
            &["uds-data", "F190", "0200", "--json", "--show-identifiers"],
            &ENGINE,
        ),
        &HS,
    );
    let outcome = obdkit(&args, fake);
    assert_eq!(outcome.code, 1);
    assert_eq!(
        outcome.json(),
        json!({
            "command": "uds-data",
            "protocol": "hs-can-500",
            "request_id": "7E0",
            "response_id": "7E8",
            "records": [
                {
                    "identifier": "F190",
                    "data": "5A 5A 5A 46 41 4B 45 46 41 4B 45 46 41 4B 45 5A 5A",
                    "text": std::str::from_utf8(FAKE_VIN).unwrap(),
                },
                { "identifier": "0200", "error": "service 22: no answer" },
            ],
            "strays": [],
            "identifiers_masked": false,
        })
    );
}

#[test]
fn uds_dtcs_reads_the_codes_that_match_the_status_mask() {
    let answer = [
        0x59, 0x02, 0x2F, 0x01, 0x33, 0x00, 0x2F, 0x04, 0x20, 0x11, 0x08,
    ];
    let fake = Fake::new().on(engine(), &[0x19, 0x02, 0xFF], &[(0x7E8, &answer)]);
    let outcome = obdkit(&with(&with(&["uds-dtcs"], &ENGINE), &HS), fake);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.stdout,
        "Control unit at 7E0, answering from 7E8\n\
         Trouble codes with status mask FF; the control unit supports the status bits 2F\n\
         In brackets: the code read as an SAE J2012 code and failure type, which holds if \
         the control unit uses one of those formats\n  \
           013300 (P0133-00)  status 2F: test failed, test failed this operation cycle, \
         pending, confirmed, test failed since last clear\n  \
           042011 (P0420-11)  status 08: confirmed\n"
    );

    let fake = Fake::new().on(
        engine(),
        &[0x19, 0x02, 0x08],
        &[(0x7E8, &[0x59, 0x02, 0x2F])],
    );
    let args = with(&with(&["uds-dtcs", "--mask", "08"], &ENGINE), &HS);
    let outcome = obdkit(&args, fake);
    assert_eq!(outcome.code, 0);
    assert!(outcome.stdout.ends_with("status bits 2F\n  none\n"));
}

#[test]
fn uds_dtcs_in_json() {
    let answer = [0x59, 0x02, 0x2F, 0x04, 0x20, 0x11, 0x09];
    let fake = Fake::new().on(engine(), &[0x19, 0x02, 0x09], &[(0x7E8, &answer)]);
    let args = with(&with(&["uds-dtcs", "--mask", "09", "--json"], &ENGINE), &HS);
    let outcome = obdkit(&args, fake);
    assert_eq!(
        outcome.json(),
        json!({
            "command": "uds-dtcs",
            "protocol": "hs-can-500",
            "request_id": "7E0",
            "response_id": "7E8",
            "status_mask": "09",
            "availability_mask": "2F",
            "codes": [{
                "dtc": "042011",
                "sae_code": "P0420",
                "failure_type": "11",
                "status": "09",
                "status_bits": ["test failed", "confirmed"],
            }],
            "strays": [],
            "identifiers_masked": false,
        })
    );
}

#[test]
fn uds_dtcs_fails_as_a_whole_when_the_list_cannot_be_read() {
    for (answers, expected) in [
        (vec![], "error: no control unit answered"),
        (
            vec![(0x7E8, &[0x7F, 0x19, 0x11][..])],
            "error: service 19: negative response, service not supported (0x11)",
        ),
        (
            vec![(0x7E8, &[0x7F, 0x19, 0x78][..])],
            "error: service 19: the answer was announced as pending and did not arrive",
        ),
        (
            vec![(0x7E8, &[0x59, 0x02, 0xFF, 0x01, 0x33][..])],
            "error: service 19: a list that ends 2 bytes into an entry",
        ),
    ] {
        let fake = Fake::new().on(engine(), &[0x19, 0x02, 0xFF], &answers);
        let outcome = obdkit(&with(&with(&["uds-dtcs"], &ENGINE), &HS), fake);
        assert_eq!(outcome.code, 1);
        assert_eq!(outcome.stdout, "");
        assert!(outcome.stderr.contains(expected), "{}", outcome.stderr);
    }
}

#[test]
fn uds_commands_reach_a_control_unit_with_29_bit_identifiers() {
    let target = CanTarget::physical(
        CanId::extended(0x18DA_10F1).unwrap(),
        CanId::extended(0x18DA_F110).unwrap(),
    )
    .unwrap();
    let fake = Fake::new().on(
        target,
        &[0x22, 0x02, 0x00],
        &[(0x18DA_F110, &[0x62, 0x02, 0x00, 0x07])],
    );
    let outcome = obdkit(
        &[
            "uds-data",
            "0200",
            "--request",
            "18DA10F1",
            "--response",
            "18DAF110",
            "--protocol",
            "hs-can-500-29bit",
        ],
        fake,
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.stdout,
        "Control unit at 18DA10F1, answering from 18DAF110\n  0200: 07\n"
    );
}

#[test]
fn uds_targets_the_driver_refuses_are_refused_before_the_adapter_is_opened() {
    for (request, response, protocol, why) in [
        ("7DF", "7E8", "hs-can-500", "functional address"),
        (
            "123",
            "7E8",
            "hs-can-500",
            "outside the diagnostic identifier range",
        ),
        ("7E0", "7E0", "hs-can-500", "the same"),
        ("7E0", "18DAF110", "hs-can-500", "different lengths"),
        ("18DA10F1", "18DAF111", "hs-can-500-29bit", "18DAF110"),
        (
            "18DB33F1",
            "18DAF110",
            "hs-can-500-29bit",
            "not a physical diagnostic request",
        ),
        (
            "7E0",
            "7E8",
            "hs-can-500-29bit",
            "11-bit identifier and the protocol has 29-bit",
        ),
        (
            "18DA10F1",
            "18DAF110",
            "hs-can-250",
            "29-bit identifier and the protocol has 11-bit",
        ),
    ] {
        for command in [&["uds-data", "F187"][..], &["uds-dtcs"]] {
            let args = with(
                command,
                &[
                    "--request",
                    request,
                    "--response",
                    response,
                    "--protocol",
                    protocol,
                ],
            );
            let outcome = obdkit(&args, Fake::new());
            assert_eq!(outcome.code, 2, "{args:?}");
            assert!(outcome.stderr.contains(why), "{}", outcome.stderr);
            assert_eq!(outcome.opened, None);
            assert!(outcome
                .log
                .iter()
                .all(|line| line.starts_with("stderr: error:")));
        }
    }
}

// ---- values

#[test]
fn values_are_printed_with_their_source_and_whether_the_definition_is_verified() {
    let file = TempFile::new("values-text", DEFINITIONS);
    let fake = Fake::new().on(
        crate::fake::physical(0x7E5, 0x7ED),
        &[0x22, 0x1E, 0x3B],
        &[(0x7ED, &[0x62, 0x1E, 0x3B, 0x05, 0x8D, 0x01])],
    );
    let args = with(
        &[
            "values",
            file.path(),
            "PACK_VOLTAGE",
            "PACK_STATE",
            "CHARGE_STATE",
        ],
        &HS,
    );
    let outcome = obdkit(&args, fake);
    assert_eq!(
        outcome.stdout,
        "PACK_VOLTAGE (Battery pack voltage): 355.25 volts\n    \
           control unit battery; source: Made-up bench readings; definition observed on a \
         vehicle\n\
         PACK_STATE (Battery pack state): CHARGING (1)\n    \
           control unit battery; source: Made-up notes; UNVERIFIED definition\n\
         CHARGE_STATE (Charging state): error: the control unit's response identifier is \
         not known, so it cannot be asked\n    \
           control unit charger; source: Made-up notes; UNVERIFIED definition\n"
    );
    assert_eq!(outcome.code, 1);
    assert_eq!(
        outcome.stderr,
        "obdkit: protocol hs-can-500: high speed CAN (pins 6 and 14), 500 kbps, 11-bit \
         identifiers\n\
         obdkit: requests go to the control unit at 7E5; answers are taken from 7ED: \
         22 1E 3B\n\
         note: 2 of 3 values use an UNVERIFIED definition: nobody has seen it hold on a \
         vehicle.\n\
         error: 1 of 3 reads failed\n"
    );
    // One request for the two values that share it, and none for the unit that cannot be
    // asked.
    assert_eq!(outcome.sent, [(0x7E5, vec![0x22, 0x1E, 0x3B])]);
    assert!(outcome.at("stderr: obdkit: requests go to") < outcome.at("request 7E5"));
}

#[test]
fn all_values_of_a_control_unit_in_json() {
    let file = TempFile::new("values-json", DEFINITIONS);
    let battery = crate::fake::physical(0x7E5, 0x7ED);
    let fake = Fake::new()
        .on(
            battery,
            &[0x22, 0x1E, 0x3B],
            &[(0x7ED, &[0x62, 0x1E, 0x3B, 0x05, 0x8D, 0x09])],
        )
        .on(
            battery,
            &[0x22, 0x1E, 0x3D],
            &[(0x7ED, &[0x62, 0x1E, 0x3D, 0x7F, 0xFF])],
        );
    let args = with(&["values", file.path(), "--unit", "battery", "--json"], &HS);
    let outcome = obdkit(&args, fake);
    assert_eq!(outcome.code, 1);
    let source = |key: &str, name: &str| json!({ "key": key, "name": name });
    assert_eq!(
        outcome.json(),
        json!({
            "command": "values",
            "protocol": "hs-can-500",
            "values": [
                {
                    "id": "PACK_VOLTAGE",
                    "name": "Battery pack voltage",
                    "control_unit": "battery",
                    "source": source("bench", "Made-up bench readings"),
                    "verification": "observed-on-vehicle",
                    "model_years_unchecked": false,
                    "status": "ok",
                    "value": 355.25,
                    "unit": "volts",
                },
                {
                    "id": "PACK_STATE",
                    "name": "Battery pack state",
                    "control_unit": "battery",
                    "source": source("notes", "Made-up notes"),
                    "verification": "unverified",
                    "model_years_unchecked": false,
                    "status": "error",
                    "error": "the enumeration has no label for 9 (received: 62 1E 3B 05 8D 09)",
                },
                {
                    "id": "PACK_CURRENT",
                    "name": "Battery pack current",
                    "control_unit": "battery",
                    "source": source("notes", "Made-up notes"),
                    "verification": "unverified",
                    "model_years_unchecked": true,
                    "status": "not-available",
                },
            ],
            "strays": [],
            "identifiers_masked": false,
        })
    );
    assert!(outcome
        .stderr
        .contains("note: 2 of 3 values use an UNVERIFIED definition"));
}

#[test]
fn values_say_when_a_model_year_limit_was_not_checked_and_apply_one_that_is_given() {
    let file = TempFile::new("values-years", DEFINITIONS);
    let battery = crate::fake::physical(0x7E5, 0x7ED);
    let fake = Fake::new().on(
        battery,
        &[0x22, 0x1E, 0x3D],
        &[(0x7ED, &[0x62, 0x1E, 0x3D, 0x00, 0x64])],
    );
    let outcome = obdkit(&with(&["values", file.path(), "PACK_CURRENT"], &HS), fake);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        outcome.stdout,
        "PACK_CURRENT (Battery pack current): 10 amps\n    \
           control unit battery; source: Made-up notes; UNVERIFIED definition; limited to \
         some model years, not checked\n"
    );

    let args = with(
        &[
            "values",
            file.path(),
            "PACK_CURRENT",
            "--model-year",
            "2015",
        ],
        &HS,
    );
    let outcome = obdkit(&args, Fake::new());
    assert_eq!(outcome.code, 1);
    assert!(outcome
        .stdout
        .contains("error: the definition does not apply to model year 2015\n"));
    assert!(!outcome.stdout.contains("not checked"));
    assert!(outcome
        .stderr
        .contains("obdkit: no request can be sent for the chosen values"));
    assert!(outcome.sent.is_empty());
}

#[test]
fn values_report_what_the_control_unit_did_instead_of_answering() {
    let file = TempFile::new("values-errors", DEFINITIONS);
    let fake = Fake::new()
        .on(engine(), &[0x01, 0x0C], &[(0x7E8, &[0x7F, 0x01, 0x78])])
        .on(engine(), &[0x21, 0x04], &[(0x7E8, &[0x7F, 0x21, 0x12])])
        .on(
            engine(),
            &[0x1A, 0x9B],
            &[
                (0x7E8, &message(&[0x5A, 0x9A], FAKE_VIN, 0)),
                (0x7E8, &[0x5A, 0x9B, 0x07]),
            ],
        )
        .on(engine(), &[0x09, 0x04], &[]);
    let args = with(
        &[
            "values",
            file.path(),
            "ENGINE_SPEED",
            "OIL_LEVEL",
            "VARIANT",
            "INFO_COUNT",
        ],
        &HS,
    );
    let outcome = obdkit(&args, fake);
    assert_eq!(outcome.code, 1);
    for line in [
        "ENGINE_SPEED (Engine speed): error: service 01: the answer was announced as pending \
         and did not arrive\n",
        "OIL_LEVEL (Oil level): error: service 21: negative response, sub-function not \
         supported (0x12)\n",
        "VARIANT (Variant): 7 number\n",
        "INFO_COUNT (Number of items): error: service 09: no answer\n",
        "Set aside (messages that do not answer what was asked)\n  \
           7E8: 5A 9A 5A 5A 5A ** ** ** ** ** ** ** ** ** ** ** ** ** **\n",
    ] {
        assert!(
            outcome.stdout.contains(line),
            "{line}\nnot in\n{}",
            outcome.stdout
        );
    }
    assert!(outcome.stderr.contains("note: identifiers are masked"));
    assert!(outcome.stderr.ends_with("error: 3 of 4 reads failed\n"));
}

#[test]
fn values_that_cannot_be_planned_fail_before_the_adapter_is_opened() {
    let file = TempFile::new("values-plan", DEFINITIONS);
    let broken = TempFile::new("values-broken", &DEFINITIONS.replace("\"22\"", "\"2E\""));
    let missing = format!("{}.missing", file.path());
    for (args, why) in [
        (
            vec!["values", file.path(), "NOPE"],
            "the file has no value `NOPE`",
        ),
        (
            vec!["values", file.path(), "--unit", "gearbox"],
            "the file has no control unit `gearbox`",
        ),
        (vec!["values", &missing, "PACK_VOLTAGE"], ".missing: "),
        (
            vec!["values", broken.path(), "PACK_VOLTAGE"],
            "uses service 0x2E, which is not on the read-only list",
        ),
    ] {
        let outcome = obdkit(&with(&args, &HS), Fake::new());
        assert_eq!(outcome.code, 1, "{args:?}");
        assert!(outcome.stderr.starts_with("error: "));
        assert!(outcome.stderr.contains(why), "{}", outcome.stderr);
        assert_eq!(outcome.opened, None);
        assert_eq!(outcome.stdout, "");
    }
    let args = [
        "values",
        file.path(),
        "PACK_VOLTAGE",
        "--protocol",
        "hs-can-500-29bit",
    ];
    let outcome = obdkit(&args, Fake::new());
    assert_eq!(outcome.code, 1);
    assert!(outcome.stderr.contains("11-bit identifiers"));
    assert_eq!(outcome.opened, None);
}

// ---- failures

#[test]
fn a_restart_a_can_error_and_a_timeout_each_end_the_command_with_their_own_message() {
    let restart = || obdkit_stn::Error::AdapterReset;
    let can = || obdkit_stn::Error::Fault {
        command: "0100".into(),
        fault: Fault::CanError,
    };
    let timeout = || obdkit_stn::Error::Timeout {
        command: "0100".into(),
    };
    let file = TempFile::new("values-failures", DEFINITIONS);
    let cases: [(&dyn Fn() -> obdkit_stn::Error, &str); 3] = [
        (
            &restart,
            "error: the adapter restarted and lost its settings",
        ),
        (
            &can,
            "error: CAN error on `0100`: the adapter could not use the bus",
        ),
        (
            &timeout,
            "error: timeout: the adapter did not finish `0100` in time",
        ),
    ];
    for (error, message) in cases {
        let commands: Vec<(Vec<&str>, CanTarget, Vec<u8>)> = vec![
            (vec!["obd-pids"], functional(), vec![0x01, 0x00]),
            (vec!["obd-data", "0C", "0D"], functional(), vec![0x01, 0x0C]),
            (vec!["obd-codes"], functional(), vec![0x03]),
            (vec!["obd-info"], functional(), vec![0x09, 0x02]),
            (
                with(&["uds-data", "F187", "F188"], &ENGINE),
                engine(),
                vec![0x22, 0xF1, 0x87],
            ),
            (
                with(&["uds-dtcs"], &ENGINE),
                engine(),
                vec![0x19, 0x02, 0xFF],
            ),
            (
                vec!["values", file.path(), "ENGINE_SPEED", "OIL_LEVEL"],
                engine(),
                vec![0x01, 0x0C],
            ),
        ];
        for (args, target, request) in commands {
            for json in [false, true] {
                let mut args = with(&args, &HS);
                if json {
                    args.push("--json");
                }
                // The fake fails the test if anything is sent after the failure.
                let outcome = obdkit(&args, Fake::new().fails(target, &request, error()));
                assert_eq!(outcome.code, 1, "{args:?}");
                assert_eq!(outcome.stdout, "", "{args:?}");
                assert!(
                    outcome.stderr.contains(message),
                    "{args:?}: {}",
                    outcome.stderr
                );
                assert_eq!(outcome.sent.len(), 1);
            }
        }
    }
}

#[test]
fn a_failure_in_the_middle_of_a_command_prints_no_partial_result() {
    let fake = Fake::new()
        .on(
            functional(),
            &[0x01, 0x0C],
            &[(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8])],
        )
        .fails(functional(), &[0x01, 0x0D], obdkit_stn::Error::AdapterReset);
    let outcome = obdkit(&with(&["obd-data", "0C", "0D", "0E"], &HS), fake);
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.stdout, "");
    assert!(outcome.stderr.contains("the adapter restarted"));

    let fake = Fake::new()
        .on(
            engine(),
            &[0x22, 0x02, 0x00],
            &[(0x7E8, &[0x62, 0x02, 0x00, 0x01])],
        )
        .fails(
            engine(),
            &[0x22, 0x02, 0x01],
            obdkit_stn::Error::Fault {
                command: "220201".into(),
                fault: Fault::CanError,
            },
        );
    let args = with(&with(&["uds-data", "0200", "0201", "0202"], &ENGINE), &HS);
    let outcome = obdkit(&args, fake);
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.stdout, "");
    assert!(outcome.stderr.contains("CAN error on `220201`"));
}

#[test]
fn silence_from_every_control_unit_is_an_error() {
    for (args, script) in [
        (vec!["obd-pids"], vec![vec![0x01, 0x00]]),
        (
            vec!["obd-data", "0C", "0D"],
            vec![vec![0x01, 0x0C], vec![0x01, 0x0D]],
        ),
        (vec!["obd-codes", "stored"], vec![vec![0x03]]),
        (
            vec!["obd-info"],
            vec![
                vec![0x09, 0x02],
                vec![0x09, 0x04],
                vec![0x09, 0x06],
                vec![0x09, 0x0A],
            ],
        ),
    ] {
        let fake = script.iter().fold(Fake::new(), |fake, request| {
            fake.on(functional(), request, &[])
        });
        let outcome = obdkit(&with(&args, &HS), fake);
        assert_eq!(outcome.code, 1, "{args:?}");
        assert_eq!(outcome.stdout, "");
        assert!(outcome
            .stderr
            .contains("error: no control unit answered. Is the ignition on"));
    }
}

#[test]
fn a_failure_to_select_the_protocol_sends_nothing() {
    let mut fake = Fake::new();
    fake.protocol_failure = Some(obdkit_stn::Error::UnexpectedReply {
        command: "STP 33".into(),
        reply: "?".into(),
    });
    let outcome = obdkit(&with(&["obd-pids"], &HS), fake);
    assert_eq!(outcome.code, 1);
    assert!(outcome
        .stderr
        .contains("error: `STP 33`: unexpected reply `?`"));
    assert!(outcome.sent.is_empty());
}

#[test]
fn a_port_that_cannot_be_opened_is_an_error_and_nothing_is_announced() {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run(
        ["obd-pids", "--protocol", "hs-can-500"].map(OsString::from),
        |_: Option<&str>, _: u32, _: &Privacy| -> Result<Shared, Failure> {
            Err(Failure::new(crate::failure::Kind::Port, "no such device"))
        },
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert_eq!(
        String::from_utf8(stderr).unwrap(),
        "error: no such device\n"
    );
}

#[test]
fn bad_arguments_exit_with_2_and_open_nothing() {
    for args in [
        &[][..],
        &["obd-pids"],
        &["clear-codes", "--protocol", "hs-can-500"],
        &["obd-pids", "--protocol", "auto"],
        &[
            "obd-data",
            "0C",
            "--protocol",
            "hs-can-500",
            "--protocol",
            "hs-can-250",
        ],
        &["adapter", "--json", "--json"],
    ] {
        let outcome = obdkit(args, Fake::new());
        assert_eq!(outcome.code, 2, "{args:?}");
        assert!(outcome.stderr.starts_with("error: "));
        assert_eq!(outcome.stdout, "");
        assert_eq!(outcome.opened, None);
    }
}

#[test]
fn help_prints_the_usage_and_opens_nothing() {
    let outcome = obdkit(&["--help"], Fake::new());
    assert_eq!(outcome.code, 0);
    assert_eq!(outcome.stdout, format!("{}\n", crate::args::USAGE));
    assert_eq!(outcome.stderr, "");
    assert_eq!(outcome.opened, None);
}

#[test]
fn output_that_cannot_be_written_is_an_error() {
    struct Closed;
    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "closed",
            ))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let fake = Rc::new(RefCell::new(Fake::new()));
    let mut stderr = Vec::new();
    let code = run(
        ["adapter"].map(OsString::from),
        |_: Option<&str>, _: u32, _: &Privacy| Ok(Shared(Rc::clone(&fake))),
        &mut Closed,
        &mut stderr,
    );
    assert_eq!(code, 1);
    assert_eq!(
        String::from_utf8(stderr).unwrap(),
        "error: output: closed\n"
    );
    // With standard error gone as well there is still an exit code and no panic.
    let code = run(
        ["nonsense"].map(OsString::from),
        |_: Option<&str>, _: u32, _: &Privacy| Ok(Shared(Rc::clone(&fake))),
        &mut Closed,
        &mut Closed,
    );
    assert_eq!(code, 2);
}

// ---- every request the tool can make

/// An adapter that takes any request, remembers it, and answers the requests for lists of
/// supported PIDs so that every range is asked for.
struct Recorder(Rc<RefCell<Requests>>);

/// Requests with the target each went to.
type Requests = Vec<(CanTarget, Vec<u8>)>;

impl Transport for Recorder {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        let bytes = request.bytes().to_vec();
        let answers = match bytes.as_slice() {
            [0x01, base] if base % 0x20 == 0 => vec![Message {
                id: match target.id_bits() {
                    obdkit_stn::IdBits::Eleven => 0x7E8,
                    obdkit_stn::IdBits::TwentyNine => 0x18DA_F110,
                },
                data: vec![0x41, *base, 0xFF, 0xFF, 0xFF, 0xFF],
            }],
            _ => Vec::new(),
        };
        self.0.borrow_mut().push((*target, bytes));
        Ok(answers)
    }
}

impl Device for Recorder {
    fn identity(&mut self) -> obdkit_stn::error::Result<Identity> {
        Ok(Identity {
            device: "device".into(),
            firmware: "firmware".into(),
            serial: "serial".into(),
        })
    }

    fn voltage(&mut self) -> obdkit_stn::error::Result<f32> {
        Ok(12.0)
    }

    fn protocol_description(&mut self) -> obdkit_stn::error::Result<String> {
        Ok("protocol".into())
    }

    fn set_protocol(&mut self, _: Protocol) -> obdkit_stn::error::Result<()> {
        Ok(())
    }

    fn set_response_timeout(&mut self, _: u16) -> obdkit_stn::error::Result<()> {
        Ok(())
    }
}

/// Runs the tool against a [`Recorder`] and returns every request it made.
fn recorded(args: &[String]) -> Requests {
    let requests = Rc::new(RefCell::new(Vec::new()));
    let mut args: Vec<OsString> = args.iter().map(OsString::from).collect();
    args.extend(["--interval", "0"].map(OsString::from));
    let _ = run(
        args,
        |_: Option<&str>, _: u32, _: &Privacy| Ok(Recorder(Rc::clone(&requests))),
        &mut Vec::new(),
        &mut Vec::new(),
    );
    let requests = requests.borrow().clone();
    requests
}

/// A definitions file with a value for every identifier of every service a value can be
/// read with (a spread of them for the two-byte identifiers of service 22).
fn every_definition() -> String {
    let mut values = Vec::new();
    let mut add = |service: u8, identifier: String| {
        values.push(format!(
            r#"{{ "id": "V{service:02X}_{identifier}", "name": "value", "control_unit": "unit",
                 "request": {{ "service": "{service:02X}", "identifier": "{identifier}" }},
                 "bits": {{ "offset": 0, "length": 8 }},
                 "interpretation": {{ "kind": "scaled", "unit": "number" }},
                 "provenance": {{ "source": "made-up", "verification": "unverified" }} }}"#
        ));
    };
    for service in [0x01u8, 0x09, 0x1A, 0x21] {
        for identifier in 0..=0xFFu8 {
            add(service, format!("{identifier:02X}"));
        }
    }
    for identifier in (0..=0xFFFFu16)
        .step_by(0x101)
        .chain([0x00FF, 0xF190, 0xFFFE])
    {
        add(0x22, format!("{identifier:04X}"));
    }
    format!(
        r#"{{ "format": "obdkit-definitions", "version": 1, "title": "Every request",
             "sources": {{ "made-up": {{ "name": "Made up", "reference": "none",
                           "licence": "CC0-1.0", "retrieved": "2026-01-01" }} }},
             "control_units": [ {{ "id": "unit", "name": "Unit",
                 "protocol": "iso15765-can-11bit", "bit_rate": null, "request_id": "7E0",
                 "response_id": "7E8",
                 "provenance": {{ "source": "made-up", "verification": "unverified" }} }} ],
             "values": [ {} ] }}"#,
        values.join(",\n")
    )
}

#[test]
fn every_request_the_tool_can_make_is_a_read_only_service() {
    // Written out here, not taken from any crate: the services this tool sends, the
    // sub-function it uses within service 19, and services that change a vehicle.
    const SENT: [u8; 9] = [0x01, 0x03, 0x07, 0x09, 0x0A, 0x19, 0x1A, 0x21, 0x22];
    const READ_DTCS_BY_STATUS_MASK: u8 = 0x02;
    const WRITING: [u8; 22] = [
        0x04, 0x08, 0x10, 0x11, 0x14, 0x23, 0x27, 0x28, 0x2C, 0x2E, 0x2F, 0x30, 0x31, 0x32, 0x34,
        0x35, 0x36, 0x37, 0x3B, 0x3D, 0x85, 0x87,
    ];
    let words = |words: &[&str]| {
        words
            .iter()
            .map(|word| word.to_string())
            .collect::<Vec<_>>()
    };
    let hs = words(&HS);
    let engine_unit = words(&ENGINE);
    let file = TempFile::new("every-request", &every_definition());

    let mut runs: Vec<Vec<String>> = vec![
        words(&["adapter"]),
        [words(&["obd-pids"]), hs.clone()].concat(),
        [words(&["obd-pids", "--protocol", "hs-can-500-29bit"])].concat(),
        [words(&["obd-codes"]), hs.clone()].concat(),
        [words(&["obd-info"]), hs.clone()].concat(),
        [
            words(&["values", file.path(), "--unit", "unit"]),
            hs.clone(),
        ]
        .concat(),
    ];
    // Every PID, every data identifier and every status mask.
    let pids: Vec<String> = (0..=0xFFu8).map(|pid| format!("{pid:02X}")).collect();
    runs.push([words(&["obd-data"]), pids, hs.clone()].concat());
    let identifiers: Vec<String> = (0..=0xFFFFu16).map(|did| format!("{did:04X}")).collect();
    runs.push(
        [
            words(&["uds-data"]),
            identifiers,
            engine_unit.clone(),
            hs.clone(),
        ]
        .concat(),
    );
    for mask in 0..=0xFFu8 {
        let mask = format!("{mask:02X}");
        runs.push(
            [
                words(&["uds-dtcs", "--mask", &mask]),
                engine_unit.clone(),
                hs.clone(),
            ]
            .concat(),
        );
    }

    let mut counts = std::collections::BTreeMap::new();
    for args in &runs {
        for (target, request) in recorded(args) {
            let service = request[0];
            assert!(SENT.contains(&service), "{args:?} sent {request:02X?}");
            assert!(!WRITING.contains(&service), "{args:?} sent {request:02X?}");
            assert!(request.len() <= 7, "{request:02X?}");
            if service == 0x19 {
                assert_eq!(request[1], READ_DTCS_BY_STATUS_MASK, "{request:02X?}");
                assert_eq!(request.len(), 3);
            }
            // The functional address only ever gets OBD services.
            if target == functional() || target == CanTarget::obd_functional_29bit() {
                assert!(
                    [0x01, 0x03, 0x07, 0x09, 0x0A].contains(&service),
                    "{request:02X?}"
                );
            }
            *counts.entry(service).or_insert(0usize) += 1;
        }
    }
    // Every command sent what it is expected to send, so the checks above saw it all.
    let expected = [
        // Two runs of eight ranges, 256 PIDs, 256 values.
        (0x01, 16 + 256 + 256),
        (0x03, 1),
        (0x07, 1),
        // Four information types, 256 values.
        (0x09, 4 + 256),
        (0x0A, 1),
        (0x19, 256),
        (0x1A, 256),
        (0x21, 256),
        (0x22, 65_536 + 256 + 3),
    ];
    assert_eq!(counts.into_iter().collect::<Vec<_>>(), expected);
}
