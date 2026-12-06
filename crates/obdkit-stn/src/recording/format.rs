//! The text format of a recording. See the module above for its description.

use std::time::Duration;

const HEADER: &str = "obdkit-stn recording 1";

/// Whether a recording may still contain identifying data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// As recorded.
    Raw,
    /// Passed by the scrubber.
    Scrubbed,
}

/// Which way the bytes of an entry went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    /// From the driver to the adapter.
    Written,
    /// From the adapter to the driver.
    Read,
}

/// One write by the driver, or what one read returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    /// When, counted from the opening of the link.
    pub(crate) at: Duration,
    pub(crate) direction: Direction,
    pub(crate) bytes: Vec<u8>,
    /// The line of the recording's text the entry is on, counted from 1.
    pub(crate) line: usize,
}

/// A whole recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Recording {
    pub(crate) kind: Kind,
    pub(crate) entries: Vec<Entry>,
}

/// The first line of a recording of this kind.
pub(crate) fn header(kind: Kind) -> String {
    let kind = match kind {
        Kind::Raw => "raw",
        Kind::Scrubbed => "scrubbed",
    };
    format!("{HEADER} {kind}")
}

/// The line for one entry, without a line ending. The time is cut to whole microseconds.
pub(crate) fn entry_line(at: Duration, direction: Direction, bytes: &[u8]) -> String {
    let micros = at.as_micros();
    let direction = match direction {
        Direction::Written => "tx",
        Direction::Read => "rx",
    };
    format!(
        "{}.{:06} {direction} {}",
        micros / 1_000_000,
        micros % 1_000_000,
        quote(bytes)
    )
}

/// The bytes in double quotes, as the format writes them.
pub(crate) fn quote(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() + 2);
    text.push('"');
    for &byte in bytes {
        match byte {
            b'\r' => text.push_str("\\r"),
            b'\n' => text.push_str("\\n"),
            b'\\' => text.push_str("\\\\"),
            b'"' => text.push_str("\\\""),
            0x20..=0x7E => text.push(byte as char),
            other => text.push_str(&format!("\\x{other:02X}")),
        }
    }
    text.push('"');
    text
}

fn unquote(text: &str) -> Result<Vec<u8>, String> {
    let inner = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .ok_or("the bytes are not in double quotes")?;
    let mut bytes = Vec::with_capacity(inner.len());
    let mut rest = inner.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        bytes.push(match rest.next() {
            Some(b'r') => b'\r',
            Some(b'n') => b'\n',
            Some(b'\\') => b'\\',
            Some(b'"') => b'"',
            Some(b'x') => {
                let digits = [rest.next(), rest.next()];
                let value = |digit: Option<u8>| (digit? as char).to_digit(16);
                match (value(digits[0]), value(digits[1])) {
                    (Some(high), Some(low)) => (high * 16 + low) as u8,
                    _ => return Err("`\\x` is not followed by two hex digits".into()),
                }
            }
            _ => return Err("a backslash is not followed by r, n, x, \\ or \"".into()),
        });
    }
    // One way to write each byte: anything else was not written by this format.
    if quote(&bytes) != text {
        return Err("the bytes are not written the way the format writes them".into());
    }
    Ok(bytes)
}

fn time(text: &str) -> Option<Duration> {
    let (seconds, micros) = text.split_once('.')?;
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(seconds) || !digits(micros) || micros.len() != 6 || seconds.len() > 9 {
        return None;
    }
    Some(Duration::new(
        seconds.parse().ok()?,
        micros.parse::<u32>().ok()? * 1000,
    ))
}

impl Recording {
    /// Reads a recording. The error names the line that is wrong.
    pub(crate) fn parse(text: &str) -> Result<Recording, String> {
        let mut lines = text
            .lines()
            .enumerate()
            .map(|(index, line)| (index + 1, line));
        let kind = match lines.next() {
            Some((_, first)) if first == header(Kind::Raw) => Kind::Raw,
            Some((_, first)) if first == header(Kind::Scrubbed) => Kind::Scrubbed,
            _ => {
                return Err(format!(
                    "line 1: not a recording: expected `{}` or `{}`",
                    header(Kind::Raw),
                    header(Kind::Scrubbed)
                ))
            }
        };
        let mut entries: Vec<Entry> = Vec::new();
        for (number, line) in lines {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let bad = |why: &str| format!("line {number}: {why}: `{line}`");
            let mut parts = line.splitn(3, ' ');
            let (Some(at), Some(direction), Some(bytes)) =
                (parts.next(), parts.next(), parts.next())
            else {
                return Err(bad("expected a time, tx or rx, and the bytes"));
            };
            let at = time(at).ok_or_else(|| bad("the time is not seconds with six decimals"))?;
            let direction = match direction {
                "tx" => Direction::Written,
                "rx" => Direction::Read,
                _ => return Err(bad("the direction is not tx or rx")),
            };
            let bytes = unquote(bytes).map_err(|why| bad(&why))?;
            if bytes.is_empty() {
                return Err(bad("an entry without bytes"));
            }
            if entries.last().is_some_and(|last| last.at > at) {
                return Err(bad("the time goes backwards"));
            }
            entries.push(Entry {
                at,
                direction,
                bytes,
                line: number,
            });
        }
        Ok(Recording { kind, entries })
    }

    /// Writes the recording out: the header, the comments, then the entries.
    pub(crate) fn to_text(&self, comments: &[&str]) -> String {
        let mut text = header(self.kind);
        text.push('\n');
        for comment in comments {
            text.push_str("# ");
            text.push_str(comment);
            text.push('\n');
        }
        for entry in &self.entries {
            text.push_str(&entry_line(entry.at, entry.direction, &entry.bytes));
            text.push('\n');
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "obdkit-stn recording 1 raw\n\
                          # A comment.\n\
                          \n\
                          0.000000 tx \" \"\n\
                          0.200000 tx \"ATI\\r\"\n\
                          0.203518 rx \"ELM327 v1.4b\\r\\r>\"\n\
                          12.000001 rx \"\\x00\\xFF\\\\\\\"\\n~\"\n";

    #[test]
    fn a_recording_is_read_entry_by_entry_with_its_line_numbers() {
        let recording = Recording::parse(SAMPLE).unwrap();
        assert_eq!(recording.kind, Kind::Raw);
        let entries: Vec<_> = recording
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.line,
                    entry.at.as_micros(),
                    entry.direction,
                    &entry.bytes[..],
                )
            })
            .collect();
        assert_eq!(
            entries,
            [
                (4, 0, Direction::Written, &b" "[..]),
                (5, 200_000, Direction::Written, b"ATI\r"),
                (6, 203_518, Direction::Read, b"ELM327 v1.4b\r\r>"),
                (7, 12_000_001, Direction::Read, b"\x00\xFF\\\"\n~"),
            ]
        );
    }

    #[test]
    fn writing_a_recording_and_reading_it_back_gives_the_same_entries() {
        let recording = Recording::parse(SAMPLE).unwrap();
        let text = recording.to_text(&["A comment."]);
        assert_eq!(text, SAMPLE.replace("\n\n", "\n"));
        let again = Recording::parse(&text).unwrap();
        let bytes = |recording: &Recording| -> Vec<Vec<u8>> {
            recording
                .entries
                .iter()
                .map(|entry| entry.bytes.clone())
                .collect()
        };
        assert_eq!(bytes(&again), bytes(&recording));
        let scrubbed = Recording {
            kind: Kind::Scrubbed,
            ..recording
        };
        assert!(scrubbed
            .to_text(&[])
            .starts_with("obdkit-stn recording 1 scrubbed\n0.000000 tx"));
    }

    #[test]
    fn every_byte_value_survives_and_has_one_spelling() {
        let all: Vec<u8> = (0..=255).collect();
        let quoted = quote(&all);
        assert!(quoted.is_ascii() && !quoted.contains('\r') && !quoted.contains('\n'));
        assert_eq!(unquote(&quoted).unwrap(), all);
        assert_eq!(quote(b"OK\r\r>"), "\"OK\\r\\r>\"");
        // Lower case hex, an escape for a printable byte, and a raw control character
        // are other spellings of bytes that already have one.
        for other in [
            "\"\\x0d\"",
            "\"\\x41\"",
            "\"\\x0D\"",
            "\"a\tb\"",
            "\"\u{e9}\"",
        ] {
            assert!(unquote(other).is_err(), "{other}");
        }
    }

    #[test]
    fn times_are_cut_to_microseconds_and_padded() {
        let line = entry_line(Duration::from_nanos(1_002_003_999), Direction::Read, b">");
        assert_eq!(line, "1.002003 rx \">\"");
        assert_eq!(
            entry_line(Duration::from_secs(75), Direction::Written, b"A"),
            "75.000000 tx \"A\""
        );
    }

    #[test]
    fn a_malformed_recording_is_refused_with_the_line_at_fault() {
        let header = "obdkit-stn recording 1 raw\n";
        for (text, line, why) in [
            (String::new(), 1, "not a recording"),
            ("0.000000 tx \"A\"\n".to_string(), 1, "not a recording"),
            (
                "obdkit-stn recording 2 raw\n".to_string(),
                1,
                "not a recording",
            ),
            ("obdkit-stn recording 1\n".to_string(), 1, "not a recording"),
            (format!("{header}0.000000 tx\n"), 2, "expected a time"),
            (format!("{header}0.0 tx \"A\"\n"), 2, "six decimals"),
            (format!("{header}0.0000000 tx \"A\"\n"), 2, "six decimals"),
            (format!("{header}-1.000000 tx \"A\"\n"), 2, "six decimals"),
            (format!("{header}1 tx \"A\"\n"), 2, "six decimals"),
            (format!("{header}0.000000 up \"A\"\n"), 2, "not tx or rx"),
            (format!("{header}0.000000 tx A\n"), 2, "double quotes"),
            (format!("{header}0.000000 tx \"A\n"), 2, "double quotes"),
            (format!("{header}0.000000 tx \"\n"), 2, "double quotes"),
            (format!("{header}0.000000 tx \"\"\n"), 2, "without bytes"),
            (format!("{header}0.000000 tx \"A\\q\"\n"), 2, "backslash"),
            (format!("{header}0.000000 tx \"A\\\"\n"), 2, "backslash"),
            (
                format!("{header}0.000000 tx \"\\xZ1\"\n"),
                2,
                "two hex digits",
            ),
            (
                format!("{header}0.000000 tx \"\\x1\"\n"),
                2,
                "two hex digits",
            ),
            (
                format!("{header}0.000000 tx \"\\x0d\"\n"),
                2,
                "the way the format",
            ),
            (format!("{header}0.000000 tx \"A\" \n"), 2, "double quotes"),
            (
                format!("{header}# fine\n0.500000 tx \"A\"\n0.499999 rx \"B\"\n"),
                4,
                "goes backwards",
            ),
        ] {
            let error = Recording::parse(&text).unwrap_err();
            assert!(
                error.starts_with(&format!("line {line}: ")) && error.contains(why),
                "{text:?}: {error}"
            );
        }
    }
}
