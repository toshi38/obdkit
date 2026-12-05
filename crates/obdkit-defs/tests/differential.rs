//! Compares the crate's decoder with a second one, over signal formats written here.
//!
//! The second decoder in this file works straight from a signal's `fmt` in the OBDb
//! schema, never from the imported definition, and is built differently: it gathers the
//! bytes that hold the field into one wide integer and shifts, where the crate walks the
//! bits. It follows the rules of the OBDb reference decoder, with one stated difference:
//! where that decoder clamps to `min` and `max`, both decoders here report the value as
//! out of range.

use obdkit_defs::obdb::{import, Origin};
use obdkit_defs::{DecodeError, Decoded};
use serde_json::{json, Value};

#[derive(Debug, PartialEq)]
enum Outcome {
    Short,
    NotAvailable,
    Number(f64),
    OutOfRange(f64),
    Label(String),
    NoLabel,
}

/// The second decoder. `data` is the answer after the repeated identifier.
fn reference(fmt: &Value, data: &[u8]) -> Outcome {
    let number = |field: &str| fmt.get(field).and_then(Value::as_f64);
    let flag = |field: &str| fmt.get(field).and_then(Value::as_bool).unwrap_or(false);
    let bix = fmt.get("bix").and_then(Value::as_u64).unwrap_or(0) as usize;
    let len = fmt["len"].as_u64().unwrap() as usize;
    if bix + len > 8 * data.len() {
        return Outcome::Short;
    }
    let first = bix / 8;
    let last = (bix + len - 1) / 8;
    let mut bytes = data[first..=last].to_vec();
    if flag("blsb") && len > 8 && fmt.get("map").is_none() {
        bytes.reverse();
    }
    let wide = bytes
        .iter()
        .fold(0u128, |wide, byte| (wide << 8) | u128::from(*byte));
    let below = 8 * (last + 1) - (bix + len);
    let raw = (wide >> below) & ((1u128 << len) - 1);

    if let Some(map) = fmt.get("map") {
        return match map.get(raw.to_string()) {
            Some(Value::String(label)) => Outcome::Label(label.clone()),
            Some(entry) => Outcome::Label(entry["value"].as_str().unwrap().to_owned()),
            None => Outcome::NoLabel,
        };
    }

    let raw = if flag("sign") && raw >= 1u128 << (len - 1) {
        raw as i128 - (1i128 << len)
    } else {
        raw as i128
    };
    let value = raw as f64 * number("mul").unwrap_or(1.0) / number("div").unwrap_or(1.0)
        + number("add").unwrap_or(0.0);
    let min = number("min").unwrap_or(0.0);
    let max = number("max").unwrap();
    let held = if max > min {
        value.clamp(min, max)
    } else {
        value
    };
    if number("nullmin").is_some_and(|at| held <= at + f64::EPSILON)
        || number("nullmax").is_some_and(|at| held >= at - f64::EPSILON)
    {
        return Outcome::NotAvailable;
    }
    if held == value {
        Outcome::Number(value)
    } else {
        Outcome::OutOfRange(value)
    }
}

/// The signal formats to compare: the ones in the hand-written signalset, and a grid over
/// position, width, sign, byte order, scaling, range and "no value" bounds.
fn formats() -> Vec<Value> {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/obdb_signalset.json")).unwrap();
    let mut formats: Vec<Value> = fixture["commands"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|command| command["signals"].as_array().unwrap())
        .map(|signal| signal["fmt"].clone())
        .collect();

    let scalings = [
        json!({}),
        json!({ "div": 10 }),
        json!({ "mul": 0.127, "add": -1798.574 }),
        json!({ "mul": 5, "div": 100, "add": -2 }),
        json!({ "mul": -1, "div": 3 }),
    ];
    let ranges = [
        json!({ "max": 0 }),
        json!({ "max": 100 }),
        json!({ "min": -50, "max": 50 }),
        json!({ "min": -1000, "max": 1000, "nullmin": -1000, "nullmax": 1000 }),
        json!({ "max": 255, "nullmax": 255 }),
        json!({ "max": 0, "nullmin": 0 }),
    ];
    for len in [
        1u64, 2, 3, 4, 7, 8, 9, 12, 15, 16, 17, 24, 31, 32, 33, 48, 63, 64,
    ] {
        for bix in [0u64, 1, 5, 8, 13, 16, 40] {
            for sign in [false, true] {
                for blsb in [false, true] {
                    // The importer refuses a byte swap on a field that is not whole bytes.
                    if blsb && len > 8 && (len % 8 != 0 || bix % 8 != 0) {
                        continue;
                    }
                    for scaling in &scalings {
                        for range in &ranges {
                            let mut fmt = json!({
                                "bix": bix, "len": len, "sign": sign, "blsb": blsb, "unit": "scalar"
                            });
                            for part in [scaling, range] {
                                for (key, value) in part.as_object().unwrap() {
                                    fmt[key] = value.clone();
                                }
                            }
                            formats.push(fmt);
                        }
                    }
                }
            }
            // Enumerations: text labels and object labels, with gaps.
            if len <= 16 {
                let top = (1u64 << len) - 1;
                formats.push(json!({ "bix": bix, "len": len, "map": {
                    "0": "ZERO",
                    "1": { "value": "ONE", "description": "One" },
                    top.to_string(): "TOP"
                }}));
            }
        }
    }
    formats
}

/// A small generator, so the answers are the same on every run.
struct Generator(u64);

impl Generator {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Data for one answer. The kinds are: random, all ones, all zeros, mostly small
    /// numbers, and a few that are too short.
    fn data(&mut self, kind: usize) -> Vec<u8> {
        let length = if kind == 5 {
            (self.next() % 6) as usize
        } else {
            14
        };
        (0..length)
            .map(|_| match kind {
                1 => 0xFF,
                2 => 0x00,
                3 => (self.next() & 0x03) as u8,
                4 if self.next() % 2 == 0 => 0x00,
                _ => (self.next() & 0xFF) as u8,
            })
            .collect()
    }
}

#[test]
fn the_decoder_agrees_with_a_second_decoder_on_every_format_and_answer() {
    let origin = Origin {
        name: "Hand-written formats".into(),
        reference: "crates/obdkit-defs/tests/differential.rs".into(),
        licence: "MIT".into(),
        retrieved: "2026-01-01".into(),
    };
    let mut generator = Generator(0x1234_5678_9ABC_DEF1);
    let mut compared = 0u32;
    let mut seen = [0u32; 6];
    let formats = formats();
    assert!(formats.len() > 5000, "{}", formats.len());
    for fmt in &formats {
        let signalset = json!({ "commands": [{
            "hdr": "7E5", "rax": "7ED", "cmd": {"22": "1234"}, "freq": 1,
            "signals": [{ "id": "SIG", "name": "Signal", "fmt": fmt }]
        }]});
        let result = import(&signalset.to_string(), &origin).unwrap();
        assert_eq!(result.report.skipped, [], "{fmt}");
        let value = &result.definitions.values[0];

        for kind in [0, 0, 0, 1, 2, 3, 3, 4, 4, 5, 5] {
            let data = generator.data(kind);
            let mut response = vec![0x62, 0x12, 0x34];
            response.extend_from_slice(&data);
            let (found, slot) = match value.decode(&response) {
                Ok(Decoded::Number(number)) => (Outcome::Number(number), 0),
                Ok(Decoded::NotAvailable) => (Outcome::NotAvailable, 1),
                Ok(Decoded::Label { label, .. }) => (Outcome::Label(label), 2),
                Err(DecodeError::OutOfRange { value, .. }) => (Outcome::OutOfRange(value), 3),
                Err(DecodeError::NoLabel { .. }) => (Outcome::NoLabel, 4),
                Err(DecodeError::TooShort { .. }) => (Outcome::Short, 5),
                Err(other) => panic!("{fmt} with {data:02X?}: {other}"),
            };
            assert_eq!(found, reference(fmt, &data), "{fmt} with {data:02X?}");
            seen[slot] += 1;
            compared += 1;
        }
    }
    // Every kind of outcome was compared, not only the common ones.
    assert!(seen.iter().all(|count| *count > 50), "{seen:?}");
    assert_eq!(compared as usize, formats.len() * 11);
}
