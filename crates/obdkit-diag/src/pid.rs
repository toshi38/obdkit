//! Decoding of the data behind OBD-II parameter identifiers (SAE J1979, ISO 15031-5).

use crate::dtc::Dtc;
use std::fmt;

/// The unit of a decoded number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Unit {
    Percent,
    Celsius,
    Kilopascal,
    RevolutionsPerMinute,
    KilometresPerHour,
    /// Degrees of crankshaft rotation before top dead centre.
    Degrees,
    GramsPerSecond,
    LitresPerHour,
    Seconds,
    Minutes,
    Kilometres,
    Volts,
    /// A ratio without a unit.
    Ratio,
    /// A plain count.
    Count,
}

impl fmt::Display for Unit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Unit::Percent => "%",
            Unit::Celsius => "°C",
            Unit::Kilopascal => "kPa",
            Unit::RevolutionsPerMinute => "rpm",
            Unit::KilometresPerHour => "km/h",
            Unit::Degrees => "°",
            Unit::GramsPerSecond => "g/s",
            Unit::LitresPerHour => "L/h",
            Unit::Seconds => "s",
            Unit::Minutes => "min",
            Unit::Kilometres => "km",
            Unit::Volts => "V",
            Unit::Ratio => "",
            Unit::Count => "",
        })
    }
}

/// The data of one parameter.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// A number with its unit, worked out with the standard formula of the parameter.
    ///
    /// Intake manifold absolute pressure (PID 0B) and mass air flow (PID 10) are the
    /// exception to trust with care: a vehicle can announce another full-scale value for
    /// them in PIDs 4F and 50, and that rescaling is not applied here. On such a vehicle
    /// these two numbers are wrong.
    Number { value: f64, unit: Unit },
    /// PID 01: monitor status since the codes were cleared.
    MonitorStatus(MonitorStatus),
    /// PID 02 of a freeze frame: the trouble code that caused the frame to be stored.
    /// `P0000` means no frame is stored.
    TroubleCode(Dtc),
    /// The data bytes of a parameter this crate has no decoder for.
    Raw(Vec<u8>),
}

/// How the engine ignites its fuel, which decides the set of monitors it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ignition {
    Spark,
    Compression,
}

/// An emission monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Monitor {
    Misfire,
    FuelSystem,
    ComprehensiveComponents,
    Catalyst,
    HeatedCatalyst,
    EvaporativeSystem,
    SecondaryAirSystem,
    /// Spark ignition, bit 4 of bytes C and D. Older references name this bit the A/C
    /// refrigerant monitor.
    GasolineParticulateFilter,
    OxygenSensor,
    OxygenSensorHeater,
    /// Exhaust gas recirculation and/or variable valve timing.
    EgrVvt,
    NmhcCatalyst,
    NoxAftertreatment,
    BoostPressure,
    ExhaustGasSensor,
    /// The particulate filter of a compression ignition engine.
    ParticulateFilter,
}

/// A monitor the vehicle has, and whether it has run to completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MonitorState {
    pub monitor: Monitor,
    pub complete: bool,
}

/// PID 01: the malfunction indicator, the number of stored codes and the readiness of the
/// emission monitors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorStatus {
    /// Whether the control unit commands the malfunction indicator lamp on.
    pub mil_on: bool,
    /// How many emission-related trouble codes the control unit has stored.
    pub dtc_count: u8,
    pub ignition: Ignition,
    /// The monitors the vehicle supports. Monitors it does not support are left out.
    pub monitors: Vec<MonitorState>,
}

const CONTINUOUS: [Monitor; 3] = [
    Monitor::Misfire,
    Monitor::FuelSystem,
    Monitor::ComprehensiveComponents,
];
/// Bits 0 to 7 of bytes C and D for a spark ignition engine.
const SPARK: [Option<Monitor>; 8] = [
    Some(Monitor::Catalyst),
    Some(Monitor::HeatedCatalyst),
    Some(Monitor::EvaporativeSystem),
    Some(Monitor::SecondaryAirSystem),
    Some(Monitor::GasolineParticulateFilter),
    Some(Monitor::OxygenSensor),
    Some(Monitor::OxygenSensorHeater),
    Some(Monitor::EgrVvt),
];
/// Bits 0 to 7 of bytes C and D for a compression ignition engine. Bits 2 and 4 are
/// reserved.
const COMPRESSION: [Option<Monitor>; 8] = [
    Some(Monitor::NmhcCatalyst),
    Some(Monitor::NoxAftertreatment),
    None,
    Some(Monitor::BoostPressure),
    None,
    Some(Monitor::ExhaustGasSensor),
    Some(Monitor::ParticulateFilter),
    Some(Monitor::EgrVvt),
];

fn monitor_status(data: [u8; 4]) -> MonitorStatus {
    let [a, b, c, d] = data;
    let ignition = if b & 0x08 == 0 {
        Ignition::Spark
    } else {
        Ignition::Compression
    };
    let mut monitors = Vec::new();
    // Byte B: bits 0 to 2 say a continuous monitor is supported, bits 4 to 6 that it has
    // not completed.
    for (bit, monitor) in CONTINUOUS.into_iter().enumerate() {
        if b & (1 << bit) != 0 {
            monitors.push(MonitorState {
                monitor,
                complete: b & (0x10 << bit) == 0,
            });
        }
    }
    // Byte C says which of the other monitors are supported, byte D which have not
    // completed.
    let table = match ignition {
        Ignition::Spark => SPARK,
        Ignition::Compression => COMPRESSION,
    };
    for (bit, monitor) in table.into_iter().enumerate() {
        if let Some(monitor) = monitor {
            if c & (1 << bit) != 0 {
                monitors.push(MonitorState {
                    monitor,
                    complete: d & (1 << bit) == 0,
                });
            }
        }
    }
    MonitorStatus {
        mil_on: a & 0x80 != 0,
        dtc_count: a & 0x7F,
        ignition,
        monitors,
    }
}

/// A parameter whose value is its data read as an unsigned number, times `multiplier`,
/// divided by `divisor`, plus `offset`.
struct Scaled {
    pid: u8,
    name: &'static str,
    /// Data bytes: 1 or 2.
    length: usize,
    multiplier: f64,
    divisor: f64,
    offset: f64,
    unit: Unit,
}

const fn scaled(
    pid: u8,
    name: &'static str,
    length: usize,
    (multiplier, divisor, offset): (f64, f64, f64),
    unit: Unit,
) -> Scaled {
    Scaled {
        pid,
        name,
        length,
        multiplier,
        divisor,
        offset,
        unit,
    }
}

const PLAIN: (f64, f64, f64) = (1.0, 1.0, 0.0);
/// One byte spanning 0 to 100 percent.
const PERCENT: (f64, f64, f64) = (100.0, 255.0, 0.0);
/// One byte spanning -100 to 99.2 percent, 128 meaning zero.
const TRIM: (f64, f64, f64) = (100.0, 128.0, -100.0);
/// One byte with an offset of 40 degrees.
const TEMPERATURE: (f64, f64, f64) = (1.0, 1.0, -40.0);
/// Two bytes in tenths of a degree with an offset of 40 degrees.
const CATALYST: (f64, f64, f64) = (1.0, 10.0, -40.0);

/// The formulas of SAE J1979 for service 01, which service 02 shares.
const SCALED: &[Scaled] = &[
    scaled(0x04, "Calculated engine load", 1, PERCENT, Unit::Percent),
    scaled(
        0x05,
        "Engine coolant temperature",
        1,
        TEMPERATURE,
        Unit::Celsius,
    ),
    scaled(0x06, "Short term fuel trim, bank 1", 1, TRIM, Unit::Percent),
    scaled(0x07, "Long term fuel trim, bank 1", 1, TRIM, Unit::Percent),
    scaled(0x08, "Short term fuel trim, bank 2", 1, TRIM, Unit::Percent),
    scaled(0x09, "Long term fuel trim, bank 2", 1, TRIM, Unit::Percent),
    scaled(
        0x0A,
        "Fuel pressure (gauge)",
        1,
        (3.0, 1.0, 0.0),
        Unit::Kilopascal,
    ),
    scaled(
        0x0B,
        "Intake manifold absolute pressure",
        1,
        PLAIN,
        Unit::Kilopascal,
    ),
    scaled(
        0x0C,
        "Engine speed",
        2,
        (1.0, 4.0, 0.0),
        Unit::RevolutionsPerMinute,
    ),
    scaled(0x0D, "Vehicle speed", 1, PLAIN, Unit::KilometresPerHour),
    scaled(0x0E, "Timing advance", 1, (1.0, 2.0, -64.0), Unit::Degrees),
    scaled(
        0x0F,
        "Intake air temperature",
        1,
        TEMPERATURE,
        Unit::Celsius,
    ),
    scaled(
        0x10,
        "Mass air flow rate",
        2,
        (1.0, 100.0, 0.0),
        Unit::GramsPerSecond,
    ),
    scaled(0x11, "Throttle position", 1, PERCENT, Unit::Percent),
    scaled(0x1F, "Run time since engine start", 2, PLAIN, Unit::Seconds),
    scaled(
        0x21,
        "Distance travelled with MIL on",
        2,
        PLAIN,
        Unit::Kilometres,
    ),
    scaled(
        0x22,
        "Fuel rail pressure relative to manifold vacuum",
        2,
        (79.0, 1000.0, 0.0),
        Unit::Kilopascal,
    ),
    scaled(
        0x23,
        "Fuel rail gauge pressure",
        2,
        (10.0, 1.0, 0.0),
        Unit::Kilopascal,
    ),
    scaled(0x2C, "Commanded EGR", 1, PERCENT, Unit::Percent),
    scaled(
        0x2E,
        "Commanded evaporative purge",
        1,
        PERCENT,
        Unit::Percent,
    ),
    scaled(0x2F, "Fuel tank level input", 1, PERCENT, Unit::Percent),
    scaled(0x30, "Warm-ups since codes cleared", 1, PLAIN, Unit::Count),
    scaled(
        0x31,
        "Distance travelled since codes cleared",
        2,
        PLAIN,
        Unit::Kilometres,
    ),
    scaled(
        0x33,
        "Absolute barometric pressure",
        1,
        PLAIN,
        Unit::Kilopascal,
    ),
    scaled(
        0x3C,
        "Catalyst temperature, bank 1 sensor 1",
        2,
        CATALYST,
        Unit::Celsius,
    ),
    scaled(
        0x3D,
        "Catalyst temperature, bank 2 sensor 1",
        2,
        CATALYST,
        Unit::Celsius,
    ),
    scaled(
        0x3E,
        "Catalyst temperature, bank 1 sensor 2",
        2,
        CATALYST,
        Unit::Celsius,
    ),
    scaled(
        0x3F,
        "Catalyst temperature, bank 2 sensor 2",
        2,
        CATALYST,
        Unit::Celsius,
    ),
    scaled(
        0x42,
        "Control module voltage",
        2,
        (1.0, 1000.0, 0.0),
        Unit::Volts,
    ),
    scaled(0x43, "Absolute load value", 2, PERCENT, Unit::Percent),
    scaled(
        0x44,
        "Commanded equivalence ratio",
        2,
        (1.0, 32768.0, 0.0),
        Unit::Ratio,
    ),
    scaled(
        0x45,
        "Relative throttle position",
        1,
        PERCENT,
        Unit::Percent,
    ),
    scaled(
        0x46,
        "Ambient air temperature",
        1,
        TEMPERATURE,
        Unit::Celsius,
    ),
    scaled(
        0x47,
        "Absolute throttle position B",
        1,
        PERCENT,
        Unit::Percent,
    ),
    scaled(
        0x48,
        "Absolute throttle position C",
        1,
        PERCENT,
        Unit::Percent,
    ),
    scaled(
        0x49,
        "Accelerator pedal position D",
        1,
        PERCENT,
        Unit::Percent,
    ),
    scaled(
        0x4A,
        "Accelerator pedal position E",
        1,
        PERCENT,
        Unit::Percent,
    ),
    scaled(
        0x4B,
        "Accelerator pedal position F",
        1,
        PERCENT,
        Unit::Percent,
    ),
    scaled(
        0x4C,
        "Commanded throttle actuator",
        1,
        PERCENT,
        Unit::Percent,
    ),
    scaled(0x4D, "Time run with MIL on", 2, PLAIN, Unit::Minutes),
    scaled(0x4E, "Time since codes cleared", 2, PLAIN, Unit::Minutes),
    scaled(
        0x59,
        "Fuel rail absolute pressure",
        2,
        (10.0, 1.0, 0.0),
        Unit::Kilopascal,
    ),
    scaled(
        0x5A,
        "Relative accelerator pedal position",
        1,
        PERCENT,
        Unit::Percent,
    ),
    scaled(
        0x5B,
        "Hybrid battery pack remaining life",
        1,
        PERCENT,
        Unit::Percent,
    ),
    scaled(
        0x5C,
        "Engine oil temperature",
        1,
        TEMPERATURE,
        Unit::Celsius,
    ),
    scaled(
        0x5E,
        "Engine fuel rate",
        2,
        (1.0, 20.0, 0.0),
        Unit::LitresPerHour,
    ),
];

const MONITOR_STATUS: u8 = 0x01;
const FREEZE_FRAME_CODE: u8 = 0x02;

/// The name of a parameter this crate decodes.
pub fn pid_name(pid: u8) -> Option<&'static str> {
    match pid {
        MONITOR_STATUS => Some("Monitor status since codes cleared"),
        FREEZE_FRAME_CODE => Some("Trouble code that stored the freeze frame"),
        _ => SCALED
            .iter()
            .find(|entry| entry.pid == pid)
            .map(|entry| entry.name),
    }
}

/// Why data could not be decoded: the number of bytes the parameter must have, exactly
/// or at least.
pub(crate) struct WrongLength {
    pub(crate) expected: usize,
    pub(crate) exactly: bool,
}

/// Decodes the four data bytes of PID 01.
pub(crate) fn decode_monitor_status(
    data: &[u8],
) -> std::result::Result<MonitorStatus, WrongLength> {
    match <[u8; 4]>::try_from(data) {
        Ok(data) => Ok(monitor_status(data)),
        Err(_) => Err(WrongLength {
            expected: 4,
            exactly: true,
        }),
    }
}

/// Decodes the data bytes of `pid`. `freeze_frame` says the data came from service 02.
///
/// A parameter with a decoder must have exactly the length the standard gives it. Any
/// other parameter is returned raw and must have at least one byte.
pub(crate) fn decode(
    pid: u8,
    data: &[u8],
    freeze_frame: bool,
) -> std::result::Result<Value, WrongLength> {
    let exactly = |expected: usize| {
        if data.len() == expected {
            Ok(())
        } else {
            Err(WrongLength {
                expected,
                exactly: true,
            })
        }
    };
    if pid == MONITOR_STATUS {
        return decode_monitor_status(data).map(Value::MonitorStatus);
    }
    if pid == FREEZE_FRAME_CODE && freeze_frame {
        exactly(2)?;
        return Ok(Value::TroubleCode(Dtc::from_bytes([data[0], data[1]])));
    }
    if let Some(entry) = SCALED.iter().find(|entry| entry.pid == pid) {
        exactly(entry.length)?;
        let raw = data
            .iter()
            .fold(0u32, |raw, byte| raw << 8 | u32::from(*byte));
        return Ok(Value::Number {
            value: f64::from(raw) * entry.multiplier / entry.divisor + entry.offset,
            unit: entry.unit,
        });
    }
    if data.is_empty() {
        return Err(WrongLength {
            expected: 1,
            exactly: false,
        });
    }
    Ok(Value::Raw(data.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(pid: u8, data: &[u8]) -> (f64, Unit) {
        match decode(pid, data, false) {
            Ok(Value::Number { value, unit }) => (value, unit),
            _ => panic!("PID {pid:02X} did not decode to a number"),
        }
    }

    #[test]
    fn each_formula_gives_the_values_of_the_standard() {
        // Lowest and highest raw value, and one in between, worked out by hand from the
        // formulas of SAE J1979.
        let table: &[(u8, &[u8], f64, Unit)] = &[
            (0x04, &[0x00], 0.0, Unit::Percent),
            (0x04, &[0xFF], 100.0, Unit::Percent),
            (0x04, &[0x33], 20.0, Unit::Percent),
            (0x05, &[0x00], -40.0, Unit::Celsius),
            (0x05, &[0xFF], 215.0, Unit::Celsius),
            (0x05, &[0x7B], 83.0, Unit::Celsius),
            (0x06, &[0x00], -100.0, Unit::Percent),
            (0x06, &[0x80], 0.0, Unit::Percent),
            (0x06, &[0xFF], 99.21875, Unit::Percent),
            (0x07, &[0x90], 12.5, Unit::Percent),
            (0x08, &[0x70], -12.5, Unit::Percent),
            (0x09, &[0x80], 0.0, Unit::Percent),
            (0x0A, &[0xFF], 765.0, Unit::Kilopascal),
            (0x0A, &[0x64], 300.0, Unit::Kilopascal),
            (0x0B, &[0x00], 0.0, Unit::Kilopascal),
            (0x0B, &[0xFF], 255.0, Unit::Kilopascal),
            (0x0C, &[0x00, 0x00], 0.0, Unit::RevolutionsPerMinute),
            (0x0C, &[0xFF, 0xFF], 16383.75, Unit::RevolutionsPerMinute),
            (0x0C, &[0x1A, 0xF8], 1726.0, Unit::RevolutionsPerMinute),
            (0x0D, &[0xFF], 255.0, Unit::KilometresPerHour),
            (0x0D, &[0x32], 50.0, Unit::KilometresPerHour),
            (0x0E, &[0x00], -64.0, Unit::Degrees),
            (0x0E, &[0xFF], 63.5, Unit::Degrees),
            (0x0E, &[0x80], 0.0, Unit::Degrees),
            (0x0F, &[0x3C], 20.0, Unit::Celsius),
            (0x10, &[0x00, 0x00], 0.0, Unit::GramsPerSecond),
            (0x10, &[0xFF, 0xFF], 655.35, Unit::GramsPerSecond),
            (0x10, &[0x01, 0x90], 4.0, Unit::GramsPerSecond),
            (0x11, &[0xFF], 100.0, Unit::Percent),
            (0x1F, &[0xFF, 0xFF], 65535.0, Unit::Seconds),
            (0x1F, &[0x01, 0x2C], 300.0, Unit::Seconds),
            (0x21, &[0x00, 0x00], 0.0, Unit::Kilometres),
            (0x21, &[0x01, 0x00], 256.0, Unit::Kilometres),
            (0x22, &[0x03, 0xE8], 79.0, Unit::Kilopascal),
            (0x23, &[0xFF, 0xFF], 655350.0, Unit::Kilopascal),
            (0x23, &[0x00, 0x0A], 100.0, Unit::Kilopascal),
            (0x2C, &[0xFF], 100.0, Unit::Percent),
            (0x2E, &[0x00], 0.0, Unit::Percent),
            (0x2F, &[0x66], 40.0, Unit::Percent),
            (0x30, &[0x2A], 42.0, Unit::Count),
            (0x31, &[0x30, 0x39], 12345.0, Unit::Kilometres),
            (0x33, &[0x65], 101.0, Unit::Kilopascal),
            (0x3C, &[0x00, 0x00], -40.0, Unit::Celsius),
            (0x3C, &[0xFF, 0xFF], 6513.5, Unit::Celsius),
            (0x3D, &[0x11, 0x94], 410.0, Unit::Celsius),
            (0x3E, &[0x01, 0x90], 0.0, Unit::Celsius),
            (0x3F, &[0x01, 0x95], 0.5, Unit::Celsius),
            (0x42, &[0xFF, 0xFF], 65.535, Unit::Volts),
            (0x42, &[0x36, 0xB0], 14.0, Unit::Volts),
            (0x43, &[0xFF, 0xFF], 25700.0, Unit::Percent),
            (0x43, &[0x00, 0xFF], 100.0, Unit::Percent),
            (0x44, &[0x80, 0x00], 1.0, Unit::Ratio),
            (0x44, &[0x40, 0x00], 0.5, Unit::Ratio),
            (0x45, &[0xFF], 100.0, Unit::Percent),
            (0x46, &[0x28], 0.0, Unit::Celsius),
            (0x47, &[0x33], 20.0, Unit::Percent),
            (0x48, &[0x33], 20.0, Unit::Percent),
            (0x49, &[0x66], 40.0, Unit::Percent),
            (0x4A, &[0x66], 40.0, Unit::Percent),
            (0x4B, &[0x66], 40.0, Unit::Percent),
            (0x4C, &[0x99], 60.0, Unit::Percent),
            (0x4D, &[0x00, 0x3C], 60.0, Unit::Minutes),
            (0x4E, &[0xFF, 0xFF], 65535.0, Unit::Minutes),
            (0x59, &[0x00, 0x64], 1000.0, Unit::Kilopascal),
            (0x5A, &[0xCC], 80.0, Unit::Percent),
            (0x5B, &[0xFF], 100.0, Unit::Percent),
            (0x5C, &[0x82], 90.0, Unit::Celsius),
            (0x5E, &[0xFF, 0xFF], 3276.75, Unit::LitresPerHour),
            (0x5E, &[0x00, 0x28], 2.0, Unit::LitresPerHour),
        ];
        for (pid, data, value, unit) in table {
            let (decoded, decoded_unit) = number(*pid, data);
            assert!(
                (decoded - value).abs() < 1e-9,
                "PID {pid:02X} {data:02X?}: {decoded} is not {value}"
            );
            assert_eq!(decoded_unit, *unit, "PID {pid:02X}");
        }
        // Every entry of the table is exercised above.
        for entry in SCALED {
            assert!(
                table.iter().any(|(pid, ..)| *pid == entry.pid),
                "PID {:02X} has no case",
                entry.pid
            );
        }
    }

    #[test]
    fn the_table_is_in_order_without_repeats_and_reserved_pids_stay_out() {
        assert!(SCALED.windows(2).all(|pair| pair[0].pid < pair[1].pid));
        for entry in SCALED {
            assert!(entry.length == 1 || entry.length == 2);
            assert!(entry.pid % 0x20 != 0 && entry.pid > FREEZE_FRAME_CODE);
        }
    }

    #[test]
    fn a_decoded_pid_must_have_exactly_its_length() {
        let mut pids: Vec<(u8, usize)> = SCALED.iter().map(|e| (e.pid, e.length)).collect();
        pids.push((MONITOR_STATUS, 4));
        for (pid, length) in pids {
            for wrong in (0..=6).filter(|wrong| *wrong != length) {
                let data = vec![0x55; wrong];
                assert!(
                    matches!(decode(pid, &data, false), Err(WrongLength { expected, exactly: true }) if expected == length),
                    "PID {pid:02X} with {wrong} bytes"
                );
            }
            assert!(decode(pid, &vec![0x55; length], false).is_ok());
            assert!(decode(pid, &vec![0x55; length], true).is_ok());
        }
    }

    #[test]
    fn unknown_pids_come_back_raw_and_never_empty() {
        for pid in [
            0x00u8, 0x03, 0x12, 0x13, 0x1C, 0x20, 0x24, 0x4F, 0x51, 0x9F, 0xFF,
        ] {
            assert_eq!(
                decode(pid, &[0xDE, 0xAD], false).ok(),
                Some(Value::Raw(vec![0xDE, 0xAD]))
            );
            assert!(matches!(
                decode(pid, &[], false),
                Err(WrongLength {
                    expected: 1,
                    exactly: false
                })
            ));
            assert_eq!(pid_name(pid), None);
        }
    }

    #[test]
    fn pid_02_is_a_trouble_code_only_in_a_freeze_frame() {
        assert_eq!(
            decode(0x02, &[0x01, 0x33], true).ok(),
            Some(Value::TroubleCode(Dtc::from_bytes([0x01, 0x33])))
        );
        assert_eq!(
            decode(0x02, &[0x01, 0x33], false).ok(),
            Some(Value::Raw(vec![0x01, 0x33]))
        );
        for wrong in [&[][..], &[0x01], &[0x01, 0x33, 0x00]] {
            assert!(matches!(
                decode(0x02, wrong, true),
                Err(WrongLength {
                    expected: 2,
                    exactly: true
                })
            ));
        }
    }

    #[test]
    fn names_exist_for_exactly_the_decoded_pids() {
        assert_eq!(pid_name(0x0C), Some("Engine speed"));
        assert_eq!(pid_name(0x01), Some("Monitor status since codes cleared"));
        assert!(pid_name(0x02).is_some());
        let named = (0u8..=0xFF).filter(|pid| pid_name(*pid).is_some()).count();
        assert_eq!(named, SCALED.len() + 2);
    }

    #[test]
    fn monitor_status_of_a_spark_ignition_engine() {
        // MIL on with 3 codes. Misfire and components supported, components incomplete.
        // Catalyst, evaporative system, both oxygen sensor monitors and EGR supported;
        // evaporative system and EGR incomplete.
        let status = monitor_status([0x83, 0b0100_0101, 0b1110_0101, 0b1000_0100]);
        assert!(status.mil_on);
        assert_eq!(status.dtc_count, 3);
        assert_eq!(status.ignition, Ignition::Spark);
        let state = |monitor, complete| MonitorState { monitor, complete };
        assert_eq!(
            status.monitors,
            [
                state(Monitor::Misfire, true),
                state(Monitor::ComprehensiveComponents, false),
                state(Monitor::Catalyst, true),
                state(Monitor::EvaporativeSystem, false),
                state(Monitor::OxygenSensor, true),
                state(Monitor::OxygenSensorHeater, true),
                state(Monitor::EgrVvt, false),
            ]
        );
    }

    #[test]
    fn monitor_status_of_a_compression_ignition_engine() {
        // MIL off, no codes. All continuous monitors supported and complete. Every bit of
        // byte C set: the two reserved bits name no monitor. Boost pressure and
        // particulate filter incomplete.
        let status = monitor_status([0x00, 0b0000_1111, 0xFF, 0b0100_1000]);
        assert!(!status.mil_on);
        assert_eq!(status.dtc_count, 0);
        assert_eq!(status.ignition, Ignition::Compression);
        let state = |monitor, complete| MonitorState { monitor, complete };
        assert_eq!(
            status.monitors,
            [
                state(Monitor::Misfire, true),
                state(Monitor::FuelSystem, true),
                state(Monitor::ComprehensiveComponents, true),
                state(Monitor::NmhcCatalyst, true),
                state(Monitor::NoxAftertreatment, true),
                state(Monitor::BoostPressure, false),
                state(Monitor::ExhaustGasSensor, true),
                state(Monitor::ParticulateFilter, false),
                state(Monitor::EgrVvt, true),
            ]
        );
    }

    #[test]
    fn every_monitor_bit_maps_to_the_monitor_of_the_published_table() {
        // Byte B: the continuous monitors, the same for both kinds of engine. Supported
        // bit, incomplete bit, monitor.
        let continuous = [
            (0, 4, Monitor::Misfire),
            (1, 5, Monitor::FuelSystem),
            (2, 6, Monitor::ComprehensiveComponents),
        ];
        // Bytes C (supported) and D (incomplete), bit by bit, for each kind of engine.
        let spark = [
            (0, Monitor::Catalyst),
            (1, Monitor::HeatedCatalyst),
            (2, Monitor::EvaporativeSystem),
            (3, Monitor::SecondaryAirSystem),
            (4, Monitor::GasolineParticulateFilter),
            (5, Monitor::OxygenSensor),
            (6, Monitor::OxygenSensorHeater),
            (7, Monitor::EgrVvt),
        ];
        let compression = [
            (0, Monitor::NmhcCatalyst),
            (1, Monitor::NoxAftertreatment),
            (3, Monitor::BoostPressure),
            (5, Monitor::ExhaustGasSensor),
            (6, Monitor::ParticulateFilter),
            (7, Monitor::EgrVvt),
        ];
        let state = |monitor, complete| MonitorState { monitor, complete };
        for ignition_bit in [0x00u8, 0x08] {
            for (supported, incomplete, monitor) in continuous {
                let b = ignition_bit | 1 << supported;
                assert_eq!(
                    monitor_status([0, b, 0, 0]).monitors,
                    [state(monitor, true)]
                );
                assert_eq!(
                    monitor_status([0, b | 1 << incomplete, 0, 0]).monitors,
                    [state(monitor, false)]
                );
                // The incomplete bit of a monitor that is not supported adds nothing.
                assert!(monitor_status([0, ignition_bit | 1 << incomplete, 0, 0])
                    .monitors
                    .is_empty());
            }
        }
        for (ignition_bit, table) in [(0x00u8, &spark[..]), (0x08, &compression[..])] {
            for bit in 0..8 {
                let expected = table.iter().find(|(at, _)| *at == bit).map(|(_, m)| *m);
                let supported = monitor_status([0, ignition_bit, 1 << bit, 0]).monitors;
                let incomplete = monitor_status([0, ignition_bit, 1 << bit, 1 << bit]).monitors;
                match expected {
                    Some(monitor) => {
                        assert_eq!(supported, [state(monitor, true)], "bit {bit}");
                        assert_eq!(incomplete, [state(monitor, false)], "bit {bit}");
                    }
                    // Reserved bits name no monitor.
                    None => assert!(supported.is_empty() && incomplete.is_empty()),
                }
                assert!(monitor_status([0, ignition_bit, 0, 1 << bit])
                    .monitors
                    .is_empty());
            }
        }
    }

    #[test]
    fn mil_and_code_count_share_byte_a() {
        for a in 0..=u8::MAX {
            let status = monitor_status([a, 0, 0, 0]);
            assert_eq!(status.mil_on, a >= 0x80);
            assert_eq!(status.dtc_count, a % 0x80);
        }
        assert_eq!(monitor_status([0, 0x00, 0, 0]).ignition, Ignition::Spark);
        assert_eq!(
            monitor_status([0, 0x08, 0, 0]).ignition,
            Ignition::Compression
        );
    }

    #[test]
    fn units_print_their_symbol() {
        assert_eq!(Unit::Kilopascal.to_string(), "kPa");
        assert_eq!(Unit::RevolutionsPerMinute.to_string(), "rpm");
        assert_eq!(Unit::Celsius.to_string(), "°C");
        assert_eq!(Unit::Count.to_string(), "");
    }
}
