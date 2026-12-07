//! Whether the adapter can go to sleep by itself.
//!
//! An adapter that sleeps wakes up through a reset (the manual: it "will wake up and
//! perform an ATWS reset"), and comes back on its defaults at the same serial rate. The
//! driver sees a restart only in what the adapter prints afterwards, so an adapter that
//! can fall asleep on a trigger of its own is refused at initialisation.
//!
//! `STSLCS` prints the active PowerSave configuration, one setting to a line. The lines
//! and their forms are those of the manual's description of the command:
//!
//! ```text
//! CTRL MODE: <NATIVE/ELM327>
//! PWR_CTRL: LOW PWR = <LOW/HIGH>
//! UART SLEEP:<ON/OFF>, <timeout> s
//! UART WAKE: <ON/OFF>, <pulse min>-<pulse max> us
//! EXT INPUT: <LOW/HIGH> = SLEEP
//! EXT SLEEP: <ON/OFF>, <LOW/HIGH> FOR <time> ms
//! EXT WAKE: <ON/OFF>, <LOW/HIGH> FOR <time> ms
//! VL SLEEP: <ON/OFF>, <</>>[!]<level> FOR <time> s
//! VL WAKE: <ON/OFF>, <</>>[!]<level> FOR <time> s
//! VCHG WAKE:<ON/OFF>, [+/-][!]<change> IN <time> ms
//! PA SLEEP: <ON/OFF>, <protocols> FOR <timeout> s
//! PA WAKE: <ON/OFF>, <protocols>
//! ```
//!
//! An OBDLink EX (firmware 5.13.1) printed the first ten, with every sleep trigger off.
//! The sleep triggers are the lines whose name ends in `SLEEP`. In the ELM327 control
//! mode other settings (programmable parameters 0E and 0F) decide when the adapter
//! sleeps, so only the native mode is accepted.

/// The command that prints the configuration.
use crate::error::Detail;

pub(crate) const SUMMARY: &str = "STSLCS";

/// What a line of the summary holds.
#[derive(Clone, Copy, PartialEq)]
enum Setting {
    ControlMode,
    /// A setting that is not a trigger.
    Other,
    /// Something that puts the adapter to sleep.
    SleepTrigger,
    WakeTrigger,
}

/// Every line the summary can have: its name, what it holds, and whether an adapter must
/// print it for the summary to be believed.
const LINES: [(&str, Setting, bool); 12] = [
    ("CTRL MODE", Setting::ControlMode, true),
    ("PWR_CTRL", Setting::Other, false),
    ("UART SLEEP", Setting::SleepTrigger, true),
    ("UART WAKE", Setting::WakeTrigger, false),
    ("EXT INPUT", Setting::Other, false),
    ("EXT SLEEP", Setting::SleepTrigger, true),
    ("EXT WAKE", Setting::WakeTrigger, false),
    ("VL SLEEP", Setting::SleepTrigger, true),
    ("VL WAKE", Setting::WakeTrigger, false),
    ("VCHG WAKE", Setting::WakeTrigger, false),
    ("PA SLEEP", Setting::SleepTrigger, false),
    ("PA WAKE", Setting::WakeTrigger, false),
];

/// Checks the reply to [`SUMMARY`]: `Ok` only if it reads as the manual describes it, the
/// control mode is the native one, and every sleep trigger it lists is off. The error
/// says what is wrong, with the line it is about quoted. Spaces are not compared, since
/// the adapter pads the names.
pub(crate) fn never_sleeps(lines: &[String]) -> Result<(), Detail> {
    let quoted = |line: &str, words: String| Detail::quote(line).and(Detail::words(words));
    let squeeze = |text: &str| -> String { text.chars().filter(|c| *c != ' ').collect() };
    let mut seen = [false; LINES.len()];
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err(quoted(
                line,
                " is not a line of the PowerSave summary".into(),
            ));
        };
        let (name, value) = (squeeze(name), squeeze(value));
        let Some(index) = LINES
            .iter()
            .position(|(known, _, _)| squeeze(known) == name)
        else {
            return Err(quoted(
                line,
                " is not a line of the PowerSave summary".into(),
            ));
        };
        if std::mem::replace(&mut seen[index], true) {
            return Err(quoted(line, " is in the PowerSave summary twice".into()));
        }
        let (known, setting, _) = LINES[index];
        let on = match value.split_once(',') {
            Some(("ON", rest)) if !rest.is_empty() => Some(true),
            Some(("OFF", rest)) if !rest.is_empty() => Some(false),
            _ => None,
        };
        match (setting, on) {
            (Setting::ControlMode, _) if value == "NATIVE" => {}
            (Setting::ControlMode, _) => {
                return Err(quoted(
                    line,
                    ": only the native PowerSave control mode is accepted, since in any other \
                     the summary does not show everything that puts the adapter to sleep"
                        .into(),
                ))
            }
            (Setting::Other, _) if !value.is_empty() => {}
            (Setting::SleepTrigger, Some(false)) | (Setting::WakeTrigger, Some(_)) => {}
            (Setting::SleepTrigger, Some(true)) => {
                return Err(quoted(
                    line,
                    format!(
                        ": the {known} trigger is on, so this adapter can go to sleep by \
                         itself. Waking up is a restart that the driver may not see. Turn the \
                         trigger off before using the adapter with this driver"
                    ),
                ))
            }
            _ => {
                return Err(quoted(
                    line,
                    format!(" does not say whether {known} is on or off"),
                ))
            }
        }
    }
    for ((known, _, required), seen) in LINES.iter().zip(seen) {
        if *required && !seen {
            return Err(Detail::words(format!(
                "the PowerSave summary has no {known} line"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What an OBDLink EX with firmware 5.13.1 printed.
    const RECORDED: [&str; 10] = [
        "CTRL MODE:  NATIVE",
        "PWR_CTRL:   LOW PWR = LOW",
        "UART SLEEP: OFF, 1200 s",
        "UART WAKE:  ON,  0-30000 us",
        "EXT INPUT:  HIGH = SLEEP",
        "EXT SLEEP:  OFF, HIGH FOR 3000 ms",
        "EXT WAKE:   ON,  LOW FOR 2000 ms",
        "VL SLEEP:   OFF, <13.00V FOR 600 s",
        "VL WAKE:    OFF, >13.20V FOR 1 s",
        "VCHG WAKE:  OFF, 0.20V IN 1000 ms",
    ];

    fn check(lines: &[&str]) -> Result<(), String> {
        let lines: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
        // The checks below read the whole text of the error.
        never_sleeps(&lines).map_err(|why| why.reveal())
    }

    /// The recorded summary with one line replaced, or left out if `with` is empty.
    fn with_line(index: usize, with: &str) -> Vec<&str> {
        let mut lines = RECORDED.to_vec();
        if with.is_empty() {
            lines.remove(index);
        } else {
            lines[index] = with;
        }
        lines
    }

    #[test]
    fn the_summary_a_real_adapter_printed_is_accepted() {
        assert_eq!(check(&RECORDED), Ok(()));
        // The manual's own example, which has the protocol activity lines as well and a
        // voltage given in steps of the converter.
        assert_eq!(
            check(&[
                "CTRL MODE: NATIVE",
                "PWR_CTRL: LOW PWR = LOW",
                "UART SLEEP: OFF, 1200 s",
                "UART WAKE: ON, 0-30000 us",
                "EXT INPUT: LOW = SLEEP",
                "EXT SLEEP: OFF, LOW FOR 3000 ms",
                "EXT WAKE: ON, HIGH FOR 2000 ms",
                "VL SLEEP: OFF, <0x8C1 FOR 600 s",
                "VL WAKE: OFF, >0x8E3 FOR 1 s",
                "VCHG WAKE: OFF, 0x022 IN 1000 ms",
                "PA SLEEP: OFF, 0x01 FOR 300 s",
                "PA WAKE: ON, 0x01",
            ]),
            Ok(())
        );
        // The names without their padding, as the manual's format has two of them.
        assert_eq!(
            check(&with_line(2, "UART SLEEP:OFF, 1200 s")),
            Ok(()),
            "no space after the colon"
        );
    }

    #[test]
    fn any_sleep_trigger_that_is_on_is_refused_by_name() {
        for (index, on, name) in [
            (2, "UART SLEEP: ON, 1200 s", "UART SLEEP"),
            (5, "EXT SLEEP:  ON, HIGH FOR 3000 ms", "EXT SLEEP"),
            (7, "VL SLEEP:   ON, <13.00V FOR 600 s", "VL SLEEP"),
            // A trigger the adapter would never act on is still on.
            (7, "VL SLEEP:   ON, <!13.00V FOR 600 s", "VL SLEEP"),
        ] {
            let why = check(&with_line(index, on)).unwrap_err();
            assert!(
                why.contains(&format!("the {name} trigger is on")) && why.contains("restart"),
                "{why}"
            );
        }
        let mut lines = RECORDED.to_vec();
        lines.push("PA SLEEP: ON, 0x01 FOR 300 s");
        assert!(check(&lines).unwrap_err().contains("the PA SLEEP trigger"));
        // A wake trigger being on or off changes nothing.
        assert_eq!(check(&with_line(3, "UART WAKE:  OFF, 0-30000 us")), Ok(()));
        assert_eq!(
            check(&with_line(8, "VL WAKE:    ON, >13.20V FOR 1 s")),
            Ok(())
        );
    }

    #[test]
    fn a_summary_that_cannot_be_read_is_refused() {
        for (index, with, part) in [
            // A sleep trigger that is missing, or says neither on nor off.
            (2, "", "no UART SLEEP line"),
            (5, "", "no EXT SLEEP line"),
            (7, "", "no VL SLEEP line"),
            (0, "", "no CTRL MODE line"),
            (2, "UART SLEEP: 1200 s", "whether UART SLEEP is on or off"),
            (2, "UART SLEEP: OFF", "whether UART SLEEP is on or off"),
            (2, "UART SLEEP: OFF,", "whether UART SLEEP is on or off"),
            (
                2,
                "UART SLEEP: off, 1200 s",
                "whether UART SLEEP is on or off",
            ),
            (
                2,
                "UART SLEEP: OFFLINE, 1200 s",
                "whether UART SLEEP is on or off",
            ),
            (2, "UART SLEEP:", "whether UART SLEEP is on or off"),
            (
                3,
                "UART WAKE:  0-30000 us",
                "whether UART WAKE is on or off",
            ),
            (1, "PWR_CTRL:", "whether PWR_CTRL is on or off"),
            // Another control mode.
            (0, "CTRL MODE:  ELM327", "only the native"),
            (0, "CTRL MODE:  OFF, 1 s", "only the native"),
            // Lines that are not part of the summary.
            (
                4,
                "EXT OUTPUT: HIGH = SLEEP",
                "not a line of the PowerSave summary",
            ),
            (4, "OK", "not a line of the PowerSave summary"),
            (4, "?", "not a line of the PowerSave summary"),
            (4, "7E8 06 41 00", "not a line of the PowerSave summary"),
            (
                4,
                "UART SLEEP OFF, 1200 s",
                "not a line of the PowerSave summary",
            ),
            // The same line twice, even if both say off.
            (3, "UART SLEEP: OFF, 1200 s", "twice"),
        ] {
            let lines = with_line(index, with);
            let why = check(&lines).unwrap_err();
            assert!(why.contains(part), "{with:?}: {why}");
        }
        assert!(check(&[]).unwrap_err().contains("no CTRL MODE line"));
        assert!(check(&["OK"]).is_err());
    }
}
