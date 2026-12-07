//! `obdkit listen`: what it asks the driver for, what it prints and what it keeps, the
//! capture file and where it may lie, and every way a listen can fail.

use super::session_log::{check_envelope, git, kinds, TempDir};
use super::*;
use crate::args::{self, Command};
use crate::failure::Kind;
use crate::listen::{CAPTURE_HEADER, CAPTURE_SUFFIX};
use obdkit_stn::{Ended, IdBits, IdFilter, RawFrame, RawProtocol, WhyUnconfirmed};
use std::path::PathBuf;
use std::time::Duration;

/// Data shaped like the start of a vehicle identification number, which must never be
/// printed: `ZZZFAKEF`.
const TEXT: [u8; 8] = *b"ZZZFAKEF";
/// Data that is no text, which must not be printed either.
const BINARY: [u8; 3] = [0x03, 0xE8, 0x7F];

fn extended(id: u32) -> CanId {
    CanId::extended(id).unwrap()
}

/// A capture of frames with 29-bit identifiers, ten milliseconds apart.
fn heard(frames: &[(u32, &[u8])], ended: Ended) -> Capture {
    Capture {
        frames: frames
            .iter()
            .enumerate()
            .map(|(at, (id, data))| RawFrame {
                id: extended(*id),
                data: data.to_vec(),
                at: Duration::from_millis(at as u64 * 10),
            })
            .collect(),
        ended,
    }
}

/// The words of a listen for one identifier and one range on the 29-bit preset at
/// 500 kbit/s, keeping the capture in `directory`.
fn listen_words(directory: &TempDir) -> Vec<String> {
    [
        "listen",
        "01200021",
        "18DAF100/1FFFFF00",
        "--raw-protocol",
        "raw-hs-500-29bit",
        "--protocol",
        "hs-can-500",
        "--frames",
        "100",
        "--duration",
        "1000",
        "--capture-dir",
    ]
    .iter()
    .map(|word| word.to_string())
    .chain([directory.path().join("captures").display().to_string()])
    .collect()
}

fn run_words(words: &[String], more: &[&str], fake: Fake) -> Outcome {
    let words: Vec<&str> = words
        .iter()
        .map(String::as_str)
        .chain(more.iter().copied())
        .collect();
    obdkit(&words, fake)
}

/// The capture files in `directory`.
fn captures(directory: &TempDir) -> Vec<PathBuf> {
    match std::fs::read_dir(directory.path().join("captures")) {
        Ok(entries) => entries.map(|entry| entry.unwrap().path()).collect(),
        Err(_) => Vec::new(),
    }
}

/// The text of the one capture file in `directory`.
fn capture_text(directory: &TempDir) -> String {
    let files = captures(directory);
    assert_eq!(files.len(), 1, "{files:?}");
    std::fs::read_to_string(&files[0]).unwrap()
}

fn some_traffic() -> Capture {
    heard(
        &[
            (0x0120_0021, &TEXT),
            (0x18DA_F110, &BINARY),
            (0x0120_0021, &TEXT),
            (0x18DA_F110, &[]),
        ],
        Ended::TimeLimit,
    )
}

/// Nothing of the frames' data is in `text`: not as hex, with or without spaces, and
/// not as characters.
fn no_frame_data_in(text: &str) {
    for needle in ["5A 5A 5A", "5A5A5A", "ZZZFAKEF", "03 E8 7F", "03E87F"] {
        assert!(!text.contains(needle), "`{needle}` in {text}");
    }
}

// ---- the command line

fn parse(words: &[&str]) -> Result<args::Invocation, Failure> {
    args::parse(words.iter().map(OsString::from))
}

const LIMITS: [&str; 6] = [
    "--frames",
    "10",
    "--duration",
    "500",
    "--protocol",
    "hs-can-500",
];

#[test]
fn a_listen_names_its_preset_its_filters_and_both_limits() {
    for (name, raw, filter) in [
        ("raw-hs-500-11bit", RawProtocol::HsCan500Kbps11Bit, "7E8"),
        (
            "raw-hs-500-29bit",
            RawProtocol::HsCan500Kbps29Bit,
            "01200021",
        ),
        ("raw-ms-125-11bit", RawProtocol::MsCan125Kbps11Bit, "7E8"),
        (
            "raw-ms-125-29bit",
            RawProtocol::MsCan125Kbps29Bit,
            "01200021",
        ),
    ] {
        let words = with(&["listen", filter, "--raw-protocol", name], &LIMITS);
        let invocation = parse(&words).unwrap();
        let Command::Listen(plan) = &invocation.command else {
            panic!("{:?}", invocation.command);
        };
        // The plan holds what the driver is given: its own types, built by its own
        // checks.
        let plan = format!("{plan:?}");
        assert!(plan.contains(&format!("raw: {raw:?}")), "{plan}");
        assert!(plan.contains("frames: 10"), "{plan}");
        assert!(plan.contains("time: 500ms"), "{plan}");
        assert_eq!(invocation.protocol, Some(Protocol::HsCan500Kbps));
        assert_eq!(invocation.timeout_ms, None);
        assert_eq!(invocation.command.name(), "listen");
    }
    // A pattern and a mask, and everything of one identifier length.
    let masked = parse(&with(
        &[
            "listen",
            "18DAF100/1FFFFF00",
            "7e8/7f8",
            "--raw-protocol",
            "raw-hs-500-29bit",
        ],
        &LIMITS,
    ));
    // The second filter has three digits on a 29-bit preset.
    assert!(masked
        .unwrap_err()
        .message
        .contains("`7e8/7f8` is not a filter for 29-bit"));
    let masked = parse(&with(
        &[
            "listen",
            "7e8/7f8",
            "123",
            "--raw-protocol",
            "raw-ms-125-11bit",
        ],
        &LIMITS,
    ))
    .unwrap();
    let plan = format!("{:?}", masked.command);
    assert!(plan.contains("\"7E8/7F8\", \"123\""), "{plan}");
    let everything = parse(&with(
        &[
            "listen",
            "--everything",
            "--raw-protocol",
            "raw-hs-500-11bit",
        ],
        &LIMITS,
    ))
    .unwrap();
    let plan = format!("{:?}", everything.command);
    assert!(plan.contains("every 11-bit identifier"), "{plan}");
    assert!(
        plan.contains(&format!("{:?}", IdFilter::everything(IdBits::Eleven))),
        "{plan}"
    );
}

#[test]
fn a_listen_the_driver_would_refuse_is_refused_before_anything_is_opened() {
    let raw = ["--raw-protocol", "raw-hs-500-29bit"];
    let bad: &[(&[&str], &str)] = &[
        (
            &["listen", "--raw-protocol", "raw-hs-500-29bit"],
            "needs the identifiers",
        ),
        (&["listen", "01200021"], "needs --raw-protocol"),
        (
            &["listen", "01200021", "--raw-protocol", "hs-can-500-29bit"],
            "--raw-protocol takes one of",
        ),
        (
            &["listen", "01200021", "--raw-protocol", "auto"],
            "--raw-protocol takes one of",
        ),
        (
            &["listen", "7E8", "--raw-protocol", "raw-hs-500-29bit"],
            "not a filter for 29-bit",
        ),
        (
            &["listen", "01200021", "--raw-protocol", "raw-hs-500-11bit"],
            "not a filter for 11-bit",
        ),
        (
            &["listen", "FFFFFFFF", "--raw-protocol", "raw-hs-500-29bit"],
            "not a filter",
        ),
        (
            &["listen", "0120002G", "--raw-protocol", "raw-hs-500-29bit"],
            "not a filter",
        ),
        (
            &["listen", "01200021/", "--raw-protocol", "raw-hs-500-29bit"],
            "not a filter",
        ),
        (
            &[
                "listen",
                "01200021/1FFFFFFF/0",
                "--raw-protocol",
                "raw-hs-500-29bit",
            ],
            "not a filter",
        ),
        // A pattern with bits its mask does not compare, and a mask longer than an
        // identifier: the driver's own refusals.
        (
            &[
                "listen",
                "01200021/1FFF0000",
                "--raw-protocol",
                "raw-hs-500-29bit",
            ],
            "outside the mask",
        ),
        (
            &[
                "listen",
                "00000000/FFFFFFFF",
                "--raw-protocol",
                "raw-hs-500-29bit",
            ],
            "outside 29-bit",
        ),
        (
            &[
                "listen",
                "01200021",
                "01200021",
                "--raw-protocol",
                "raw-hs-500-29bit",
            ],
            "given twice",
        ),
        (
            &[
                "listen",
                "01200021",
                "--everything",
                "--raw-protocol",
                "raw-hs-500-29bit",
            ],
            "not both",
        ),
        (
            &[
                "listen",
                "00000001",
                "00000002",
                "00000003",
                "00000004",
                "00000005",
                "00000006",
                "00000007",
                "00000008",
                "00000009",
                "--raw-protocol",
                "raw-hs-500-29bit",
            ],
            "9 filters",
        ),
    ];
    for (words, said) in bad {
        let error = parse(&with(words, &LIMITS)).unwrap_err();
        assert_eq!(error.kind, Kind::Usage, "{words:?}");
        assert!(error.message.contains(said), "{words:?}: {}", error.message);
    }
    // The limits: both are needed, and both have the driver's bounds.
    let protocol = ["--protocol", "hs-can-500"];
    for (limits, said) in [
        (&["--duration", "500"][..], "needs --frames"),
        (&["--frames", "10"], "needs --duration"),
        (&["--frames", "0", "--duration", "500"], "1 to 32767 frames"),
        (
            &["--frames", "32768", "--duration", "500"],
            "1 to 32767 frames",
        ),
        (
            &["--frames", "65536", "--duration", "500"],
            "--frames takes",
        ),
        (&["--frames", "ten", "--duration", "500"], "--frames takes"),
        (
            &["--frames", "10", "--duration", "99"],
            "100 to 600000 milliseconds",
        ),
        (
            &["--frames", "10", "--duration", "600001"],
            "100 to 600000 milliseconds",
        ),
        (&["--frames", "10", "--duration", "-1"], "--duration takes"),
        (
            &["--frames", "10", "--duration", "500", "--frames", "10"],
            "given twice",
        ),
        (
            &["--frames", "10", "--duration", "500", "--timeout", "100"],
            "--timeout does not apply to listen",
        ),
        (
            &["--frames", "10", "--duration", "500", "--interval", "0"],
            "--interval does not apply to listen",
        ),
        (
            &["--frames", "10", "--duration", "500", "--request", "7E0"],
            "--request does not apply to listen",
        ),
        (
            &["--frames", "10", "--duration", "500", "--sanctions", "x"],
            "--sanctions does not apply to listen",
        ),
        (
            &["--frames", "10", "--duration", "500", "--capture-dir", ""],
            "--capture-dir takes a directory",
        ),
        (
            &[
                "--frames",
                "10",
                "--duration",
                "500",
                "--everything",
                "--everything",
            ],
            "given twice",
        ),
    ] {
        let words: Vec<&str> = ["listen", "01200021"]
            .into_iter()
            .chain(raw)
            .chain(protocol)
            .chain(limits.iter().copied())
            .collect();
        let error = parse(&words).unwrap_err();
        assert_eq!(error.kind, Kind::Usage, "{limits:?}");
        assert!(
            error.message.contains(said),
            "{limits:?}: {}",
            error.message
        );
    }
    // The edges that are accepted.
    for limits in [
        ["--frames", "1", "--duration", "100"],
        ["--frames", "32767", "--duration", "600000"],
    ] {
        let words: Vec<&str> = ["listen", "01200021"]
            .into_iter()
            .chain(raw)
            .chain(protocol)
            .chain(limits)
            .collect();
        assert!(parse(&words).is_ok(), "{limits:?}");
    }
    // And the protocol to select before and after is always stated.
    let error = parse(&[
        "listen",
        "01200021",
        "--raw-protocol",
        "raw-hs-500-29bit",
        "--frames",
        "1",
        "--duration",
        "100",
    ])
    .unwrap_err();
    assert!(
        error.message.contains("needs --protocol"),
        "{}",
        error.message
    );
}

#[test]
fn the_options_of_a_listen_belong_to_no_other_command() {
    let raw_read = [
        "raw-read",
        "example",
        "50:block:FB",
        "--protocol",
        "hs-can-500",
    ];
    // The request afterwards is the one a raw read has as well.
    assert!(parse(&with(&raw_read, &["--prove-read-path"])).is_ok());
    for flag in ["--everything", "--prove-read-path", "--unproven-bit-rate"] {
        for words in [
            &["adapter"][..],
            &["obd-pids", "--protocol", "hs-can-500"],
            &raw_read,
            &["watch"],
        ] {
            if flag == "--prove-read-path" && words[0] == "raw-read" {
                continue;
            }
            let error = parse(&with(words, &[flag])).unwrap_err();
            assert_eq!(error.kind, Kind::Usage);
            assert_eq!(
                error.message,
                format!("{flag} does not apply to {}", words[0]),
                "{words:?}"
            );
        }
    }
    for option in ["--raw-protocol", "--frames", "--duration", "--capture-dir"] {
        let error = parse(&["obd-pids", "--protocol", "hs-can-500", option, "1"]).unwrap_err();
        assert_eq!(
            error.message,
            format!("{option} does not apply to obd-pids")
        );
    }
}

// ---- what a listen does and prints

#[test]
fn a_listen_asks_the_driver_for_exactly_what_was_named_and_sends_nothing() {
    let directory = TempDir::new("listen-asks");
    let outcome = run_words(
        &listen_words(&directory),
        &[],
        Fake::new().hears(Ok(some_traffic())),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let filters = [
        IdFilter::exactly(extended(0x0120_0021)),
        IdFilter::masked(extended(0x18DA_F100), 0x1FFF_FF00).unwrap(),
    ];
    let listen = Listen::new(RawProtocol::HsCan500Kbps29Bit, &filters).unwrap();
    let limits = ListenLimits::new(100, Duration::from_secs(1)).unwrap();
    assert_eq!(
        outcome.log[outcome.at("listen Listen")],
        format!("listen {listen:?} {limits:?}")
    );
    // The protocol is selected first, everything is announced before the listen, and
    // no request is made.
    assert!(outcome.at("select HsCan500Kbps") < outcome.at("listen Listen"));
    assert!(outcome.at("Nothing is sent while listening") < outcome.at("listen Listen"));
    assert!(outcome.at("no request is sent") < outcome.at("listen Listen"));
    assert!(
        outcome.at("it is the one a restarted adapter comes back on")
            < outcome.at("select HsCan500Kbps")
    );
    assert!(outcome.sent.is_empty() && outcome.raw_sent.is_empty());
    assert!(outcome.sanctions.is_empty());
    assert!(!outcome.stderr.contains("stop:"));
}

#[test]
fn a_listen_prints_counts_and_identifiers_and_no_data() {
    let directory = TempDir::new("listen-masked");
    let outcome = run_words(
        &listen_words(&directory),
        &[],
        Fake::new().hears(Ok(some_traffic())),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let file = captures(&directory).pop().unwrap();
    let expected = format!(
        "Listened on raw-hs-500-29bit: raw high speed CAN (pins 6 and 14), 500 kbps, 29-bit \
         identifiers, preset 32\n\
         Filters: 01200021, 18DAF100/1FFFFF00\n\
         4 frames, ended by the time limit (1000 ms; the frame limit was 100)\n\
         Confirmed: these are all the frames the adapter printed, and it left monitoring in \
         order\n\
         Identifiers heard\n\
         \x20 01200021: 2 frames of 8 bytes\n\
         \x20 18DAF110: 2 frames of 0 to 3 bytes\n\
         Frame data is not shown: it can hold identifiers. It is in the capture\n\
         Capture: {} (raw: every frame in full. It stays under local/)\n\
         Read path check: not made. No request was sent (--prove-read-path makes it)\n",
        file.display()
    );
    assert_eq!(outcome.stdout, expected);
    no_frame_data_in(&outcome.stdout);
    no_frame_data_in(&outcome.stderr);
    assert!(outcome.stderr.contains("note: identifiers are masked"));

    // The same in JSON.
    let directory = TempDir::new("listen-masked-json");
    let outcome = run_words(
        &listen_words(&directory),
        &["--json"],
        Fake::new().hears(Ok(some_traffic())),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    no_frame_data_in(&outcome.stdout);
    let file = captures(&directory).pop().unwrap();
    assert_eq!(
        outcome.json(),
        json!({
            "command": "listen",
            "protocol": "hs-can-500",
            "raw_protocol": "raw-hs-500-29bit",
            "preset": 32,
            "filters": ["01200021", "18DAF100/1FFFFF00"],
            "frame_limit": 100,
            "time_limit_ms": 1000,
            "frames": 4,
            "ended": "time-limit",
            "confirmed": true,
            "not_confirmed_because": null,
            "identifiers": [
                { "identifier": "01200021", "frames": 2, "shortest_bytes": 8, "longest_bytes": 8 },
                { "identifier": "18DAF110", "frames": 2, "shortest_bytes": 0, "longest_bytes": 3 },
            ],
            "capture": file.display().to_string(),
            "capture_written": true,
            "frames_in_capture": 4,
            "read_path_check": { "made": false },
            "strays": [],
            "identifiers_masked": true,
        })
    );
}

#[test]
fn frame_data_is_printed_only_with_show_identifiers() {
    let directory = TempDir::new("listen-shown");
    let outcome = run_words(
        &listen_words(&directory),
        &["--show-identifiers"],
        Fake::new().hears(Ok(some_traffic())),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(
        outcome.stdout.contains(
            "Frames (ms after the listen started, identifier, data)\n\
             \x20 0 01200021 5A 5A 5A 46 41 4B 45 46\n\
             \x20 10 18DAF110 03 E8 7F\n\
             \x20 20 01200021 5A 5A 5A 46 41 4B 45 46\n\
             \x20 30 18DAF110 (no data)\n"
        ),
        "{}",
        outcome.stdout
    );
    assert!(!outcome.stdout.contains("not shown"));
    assert!(outcome
        .stderr
        .contains("note: identifiers are printed in full"));
    assert!(!outcome.stderr.contains("identifiers are masked"));

    let directory = TempDir::new("listen-shown-json");
    let outcome = run_words(
        &listen_words(&directory),
        &["--show-identifiers", "--json"],
        Fake::new().hears(Ok(some_traffic())),
    );
    let report = outcome.json();
    assert_eq!(report["identifiers_masked"], false);
    assert_eq!(
        report["frame_data"],
        json!([
            { "at_ms": 0, "identifier": "01200021", "data": "5A 5A 5A 46 41 4B 45 46" },
            { "at_ms": 10, "identifier": "18DAF110", "data": "03 E8 7F" },
            { "at_ms": 20, "identifier": "01200021", "data": "5A 5A 5A 46 41 4B 45 46" },
            { "at_ms": 30, "identifier": "18DAF110", "data": "" },
        ])
    );
}

#[test]
fn a_listen_says_how_it_ended_and_a_quiet_bus_is_a_result() {
    let directory = TempDir::new("listen-count");
    let mut words = listen_words(&directory);
    let at = words.iter().position(|word| word == "100").unwrap();
    words[at] = "2".into();
    let two = heard(
        &[(0x0120_0021, &[1]), (0x0120_0021, &[2])],
        Ended::FrameLimit,
    );
    let outcome = run_words(&words, &[], Fake::new().hears(Ok(two)));
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(
        outcome.stdout.contains(
            "2 frames, ended by the frame limit (2 frames; the time limit was 1000 ms)\n"
        ),
        "{}",
        outcome.stdout
    );
    assert!(outcome.stdout.contains("  01200021: 2 frames of 1 byte\n"));
    assert!(capture_text(&directory).ends_with("\nconfirmed frame-limit 2\n"));

    let directory = TempDir::new("listen-quiet");
    let outcome = run_words(
        &listen_words(&directory),
        &[],
        Fake::new().hears(Ok(heard(&[], Ended::TimeLimit))),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(outcome.stdout.contains("0 frames, ended by the time limit"));
    assert!(outcome
        .stdout
        .contains("Nothing was heard: no frame with a listed identifier passed in that time"));
    assert!(!outcome.stdout.contains("Identifiers heard"));
    // Nothing was masked, so nothing is said about masking.
    assert!(
        !outcome.stderr.contains("identifiers are masked"),
        "{}",
        outcome.stderr
    );
    let text = capture_text(&directory);
    assert!(
        text.ends_with("\nconfirmed time-limit 0\n") && !text.contains("\nframe "),
        "{text}"
    );
    let directory = TempDir::new("listen-one");
    let one = heard(&[(0x0120_0021, &[])], Ended::TimeLimit);
    let outcome = run_words(&listen_words(&directory), &[], Fake::new().hears(Ok(one)));
    assert!(outcome.stdout.contains("1 frame, ended by the time limit"));
    assert!(outcome.stdout.contains("  01200021: 1 frame of 0 bytes\n"));
}

// ---- the capture file

#[test]
fn the_capture_holds_every_frame_in_full_and_says_that_it_is_raw() {
    let directory = TempDir::new("listen-capture");
    let outcome = run_words(
        &listen_words(&directory),
        &[],
        Fake::new().hears(Ok(some_traffic())),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let file = captures(&directory).pop().unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    // The name is one the leak tooling takes for a raw recording, wherever the file
    // ends up.
    assert!(
        name.starts_with("listen-2") && name.ends_with("Z-raw-hs-500-29bit.raw.rec"),
        "{name}"
    );
    assert!(name.ends_with(CAPTURE_SUFFIX));
    let gitignore = include_str!("../../../../.gitignore");
    assert!(gitignore.lines().any(|line| line == "*.raw.rec"));
    let text = std::fs::read_to_string(&file).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], CAPTURE_HEADER);
    assert_eq!(
        lines[2],
        "# Each frame is written as it arrives. The frames are confirmed as the whole \
         capture only if the last line starts with `confirmed`. Any other last line, or \
         none, means they are not."
    );
    assert_eq!(
        lines[3..8],
        [
            "raw-protocol raw-hs-500-29bit",
            "restores hs-can-500",
            "filter 01200021",
            "filter 18DAF100/1FFFFF00",
            "frame-limit 100",
        ]
    );
    assert_eq!(lines[8], "time-limit-ms 1000");
    assert!(
        lines[9].starts_with("started 2") && lines[9].ends_with('Z'),
        "{text}"
    );
    assert_eq!(
        lines[10..],
        [
            "frame 0 01200021 8 5A5A5A46414B4546",
            "frame 10 18DAF110 3 03E87F",
            "frame 20 01200021 8 5A5A5A46414B4546",
            "frame 30 18DAF110 0 ",
            "confirmed time-limit 4",
        ]
    );
    // The script that keeps raw recordings out of the tracked tree knows this first
    // line as well as the driver's.
    let script = include_str!("../../../../tools/find-raw-recordings.sh");
    assert!(
        script.contains("obdkit capture [0-9][0-9]* raw"),
        "{script}"
    );
    assert!(CAPTURE_HEADER.starts_with("obdkit capture ") && CAPTURE_HEADER.ends_with(" raw"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode(&file) & 0o777, 0o600);
        assert_eq!(mode(file.parent().unwrap()) & 0o777, 0o700);
    }
}

#[test]
fn no_capture_is_written_where_git_would_track_it() {
    let directory = TempDir::new("listen-tracked");
    git(directory.path(), &["init", "-q"]);
    let outcome = run_words(&listen_words(&directory), &[], Fake::new());
    assert_eq!(outcome.code, 1);
    // Nothing was opened, so nothing on a vehicle stopped.
    assert!(outcome.opened.is_none());
    assert!(!outcome.stderr.contains("stop:"), "{}", outcome.stderr);
    assert!(outcome.stdout.is_empty());
    assert!(
        outcome
            .stderr
            .contains("error: the capture cannot be written:")
            && outcome
                .stderr
                .contains("is inside a git work tree and git does not ignore it"),
        "{}",
        outcome.stderr
    );
    assert!(!directory.path().join("captures").exists());

    // A rule that ignores the name of a capture does not make a tracked directory a
    // place for one: the directory itself has to be ignored.
    std::fs::write(directory.path().join(".gitignore"), "*.raw.rec\n").unwrap();
    let outcome = run_words(&listen_words(&directory), &[], Fake::new());
    assert_eq!(outcome.code, 1);
    assert!(outcome.opened.is_none());
    assert!(
        outcome.stderr.contains("git does not ignore it"),
        "{}",
        outcome.stderr
    );
    assert!(!directory.path().join("captures").exists());

    // Under a directory git ignores, it is written.
    std::fs::write(directory.path().join(".gitignore"), "*.raw.rec\n/local/\n").unwrap();
    let mut words = listen_words(&directory);
    *words.last_mut().unwrap() = directory
        .path()
        .join("local/captures")
        .display()
        .to_string();
    let outcome = run_words(&words, &[], Fake::new().hears(Ok(some_traffic())));
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(
        std::fs::read_dir(directory.path().join("local/captures"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn no_capture_is_written_when_git_cannot_say_whether_the_place_is_tracked() {
    let directory = TempDir::new("listen-git-unsure");
    std::fs::write(directory.path().join(".git"), "nonsense\n").unwrap();
    let outcome = run_words(&listen_words(&directory), &[], Fake::new());
    assert_eq!(outcome.code, 1);
    assert!(outcome.opened.is_none());
    assert!(
        outcome.stderr.contains("git could not say whether"),
        "{}",
        outcome.stderr
    );
    assert!(captures(&directory).is_empty());
}

#[test]
fn the_default_place_of_a_capture_is_under_local() {
    assert_eq!(crate::listen::DEFAULT_CAPTURE_DIRECTORY, "local/captures");
    let gitignore = include_str!("../../../../.gitignore");
    assert!(gitignore.lines().any(|line| line == "/local/"));
}

// ---- the request after the listen

const SUPPORTED: &[u8] = &[0x41, 0x00, 0xBE, 0x3F, 0xA8, 0x13];

#[test]
fn the_read_path_is_proven_after_the_listen_only_when_asked() {
    let directory = TempDir::new("listen-prove");
    let fake = Fake::new().hears(Ok(some_traffic())).on(
        functional(),
        &[0x01, 0x00],
        &[(0x7E8, SUPPORTED), (0x7E9, SUPPORTED)],
    );
    let outcome = run_words(&listen_words(&directory), &["--prove-read-path"], fake);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(
        outcome.stdout.ends_with(
            "Read path check: `01 00` to 7DF was answered by 7E8, 7E9; framing proven\n"
        ),
        "{}",
        outcome.stdout
    );
    assert_eq!(outcome.sent, [(0x7DF, vec![0x01, 0x00])]);
    // It is announced before the listen and sent after it.
    assert!(
        outcome.at("after the listen, `01 00` goes to the OBD functional address 7DF")
            < outcome.at("listen Listen")
    );
    assert!(outcome.at("listen Listen") < outcome.at("request 7DF"));
    assert!(!outcome.stderr.contains("no request is sent"));

    let directory = TempDir::new("listen-prove-json");
    let fake = Fake::new().hears(Ok(some_traffic())).on(
        functional(),
        &[0x01, 0x00],
        &[(0x7E8, SUPPORTED)],
    );
    let outcome = run_words(
        &listen_words(&directory),
        &["--prove-read-path", "--json"],
        fake,
    );
    assert_eq!(
        outcome.json()["read_path_check"],
        json!({
            "made": true,
            "request": "01 00",
            "to": "7DF",
            "answered_by": ["7E8"],
            "framing_proven": true,
        })
    );
}

#[test]
fn a_read_path_that_is_not_shown_to_be_back_stops_the_procedure() {
    let can_error = || obdkit_stn::Error::Fault {
        command: driver_command(&functional(), &[0x01, 0x00]),
        fault: Fault::CanError,
    };
    type Script = fn(Fake) -> Fake;
    let silent: Script = |fake| fake.on(functional(), &[0x01, 0x00], &[]);
    let other: Script =
        |fake| fake.on(functional(), &[0x01, 0x00], &[(0x7E8, &[0x7F, 0x00, 0x11])]);
    for (name, script, said, kind) in [
        (
            "silent",
            silent,
            "no answer; framing not proven",
            "not-shown",
        ),
        (
            "other",
            other,
            "framing NOT proven: no answer is a response to service 01 PID 00",
            "not-shown",
        ),
    ] {
        let directory = TempDir::new(&format!("listen-unproven-{name}"));
        let fake = script(Fake::new().hears(Ok(some_traffic())));
        let mut words: Vec<String> = listen_words(&directory);
        words.push("--prove-read-path".into());
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let outcome = obdkit_in(&words, fake, &directory.env());
        assert_eq!(outcome.code, 1, "{name}");
        // What was heard is reported and kept, and then the command fails.
        assert!(
            outcome.stdout.contains("4 frames, ended by the time limit"),
            "{name}"
        );
        assert!(
            outcome
                .stdout
                .contains("Read path check: FAILED: `01 00` to 7DF"),
            "{name}"
        );
        assert!(outcome.stdout.contains(said), "{name}: {}", outcome.stdout);
        assert!(outcome.stderr.contains(said), "{name}: {}", outcome.stderr);
        assert_eq!(
            outcome.stderr.lines().last().unwrap(),
            crate::STOP,
            "{name}"
        );
        assert_eq!(
            capture_text(&directory).lines().last().unwrap(),
            "confirmed time-limit 4"
        );
        let events = directory.events();
        let finished = events.last().unwrap();
        assert_eq!(finished["stop"], true, "{name}");
        assert_eq!(finished["kind"], kind, "{name}");
    }
    // The request itself failing is the adapter not being as the driver believes.
    let directory = TempDir::new("listen-unproven-can");
    let fake =
        Fake::new()
            .hears(Ok(some_traffic()))
            .fails(functional(), &[0x01, 0x00], can_error());
    let outcome = run_words(&listen_words(&directory), &["--prove-read-path"], fake);
    assert_eq!(outcome.code, 1);
    assert!(outcome.stderr.contains(
        "error: the request after the listen failed, so the adapter is not as the driver \
         believes. On a vehicle: pull the adapter out of the diagnostic connector."
    ));
    assert!(outcome.stderr.contains("CAN error on `STPX h:7DF, d:0100`"));
    assert_eq!(outcome.stderr.lines().last().unwrap(), crate::STOP);
    assert!(outcome.stdout.contains("Read path check: FAILED"));
}

// ---- every way the driver can fail a listen

#[test]
fn every_failure_of_a_listen_stops_the_procedure_and_keeps_no_frame() {
    let stm = "STM 100";
    let fault = |fault: Fault| obdkit_stn::Error::Fault {
        command: stm.into(),
        fault,
    };
    let cases: Vec<(&str, obdkit_stn::Error, &str, &str)> = vec![
        (
            "buffer",
            fault(Fault::BufferFull),
            "adapter buffer full on `STM 100`: the filters let more frames through than the \
             adapter can deliver",
            "driver",
        ),
        (
            "rx",
            fault(Fault::RxError),
            "CAN receive error on `STM 100`: the adapter saw an error in a frame it \
             received, which is the sign of a bus at another bit rate",
            "driver",
        ),
        (
            "memory",
            fault(Fault::OutOfMemory),
            "`STM 100`: adapter out of memory",
            "driver",
        ),
        (
            "can",
            fault(Fault::CanError),
            "CAN error on `STM 100`",
            "can-error",
        ),
        (
            "outside",
            obdkit_stn::Error::UnexpectedReply {
                command: stm.into(),
                reply: obdkit_stn::Detail::words(
                    "a frame from 01200022, which no filter of the call accepts",
                ),
            },
            // The driver's own words, which quote nothing the adapter printed.
            "`STM 100`: unexpected reply: a frame from 01200022, which no filter of the call \
             accepts",
            "driver",
        ),
        (
            "line",
            obdkit_stn::Error::Reassembly(
                obdkit_stn::Detail::quote("012000212ZZZFAKEF")
                    .and(obdkit_stn::Detail::words(": not a CAN frame")),
            ),
            "bad response framing: <withheld: 1 line, 17 characters>: not a CAN frame (what \
             the adapter printed is withheld",
            "driver",
        ),
        (
            "timeout",
            obdkit_stn::Error::Timeout {
                command: stm.into(),
            },
            "timeout: the adapter did not finish `STM 100` in time",
            "timeout",
        ),
        (
            "restart",
            obdkit_stn::Error::AdapterReset,
            "the adapter restarted and lost its settings",
            "adapter-restart",
        ),
        (
            "refused",
            obdkit_stn::Error::RequestRefused("no protocol selected".into()),
            "request refused: no protocol selected",
            "driver",
        ),
        (
            "io",
            obdkit_stn::Error::Io(std::io::Error::other("unplugged")),
            "serial link: unplugged",
            "driver",
        ),
    ];
    for (name, error, said, kind) in cases {
        let directory = TempDir::new(&format!("listen-fails-{name}"));
        let mut words = listen_words(&directory);
        // The request afterwards is asked for, and is not made after a failed listen.
        words.push("--prove-read-path".into());
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let outcome = obdkit_in(&words, Fake::new().hears(Err(error)), &directory.env());
        assert_eq!(outcome.code, 1, "{name}");
        assert!(outcome.stdout.is_empty(), "{name}: {}", outcome.stdout);
        assert!(
            outcome.stderr.contains(&format!("error: {said}")),
            "{name}: {}",
            outcome.stderr
        );
        assert_eq!(
            outcome.stderr.lines().last().unwrap(),
            crate::STOP,
            "{name}"
        );
        assert!(outcome.sent.is_empty(), "{name}");
        no_frame_data_in(&outcome.stderr);
        // The capture says that the listen failed, in the words of standard error.
        let text = capture_text(&directory);
        let last = text.lines().last().unwrap();
        assert!(
            last.starts_with("unconfirmed ") && !text.contains("\nframe "),
            "{name}: {text}"
        );
        no_frame_data_in(&text);
        let events = directory.events();
        assert_eq!(
            kinds(&events),
            [
                "command-started",
                "protocol-selected",
                "listen",
                "command-finished"
            ],
            "{name}"
        );
        assert!(
            events[2]["error"].as_str().unwrap().contains(said),
            "{name}"
        );
        assert_eq!(events[3]["stop"], true, "{name}");
        assert_eq!(events[3]["kind"], kind, "{name}");
        assert_eq!(events[3]["exit_code"], 1, "{name}");
    }
}

#[test]
fn the_hints_of_a_failed_listen_never_say_what_the_procedure_forbids() {
    let privacy = Privacy::new(false);
    for fault in [Fault::BufferFull, Fault::RxError] {
        let failure = crate::listen::listen_failure(
            &obdkit_stn::Error::Fault {
                command: "STM 5".into(),
                fault,
            },
            &privacy,
        );
        assert!(
            failure
                .message
                .contains("On a vehicle this stops the procedure of docs/first-vehicle.md"),
            "{}",
            failure.message
        );
        assert!(failure.stops_the_procedure(false));
    }
    let wrong_rate = crate::listen::listen_failure(
        &obdkit_stn::Error::Fault {
            command: "STM 5".into(),
            fault: Fault::RxError,
        },
        &privacy,
    );
    assert!(wrong_rate
        .message
        .contains("do not listen at another bit rate to see whether it works"));
}

#[test]
fn a_protocol_that_cannot_be_selected_ends_a_listen_before_it_starts() {
    let directory = TempDir::new("listen-protocol");
    let mut fake = Fake::new();
    fake.protocol_failure = Some(obdkit_stn::Error::AdapterReset);
    let outcome = run_words(&listen_words(&directory), &[], fake);
    assert_eq!(outcome.code, 1);
    assert!(!outcome.log.iter().any(|line| line.starts_with("listen ")));
    assert_eq!(outcome.stderr.lines().last().unwrap(), crate::STOP);
}

// ---- a bus whose bit rate no request has proven

/// The words of [`listen_words`] with another raw preset and another protocol.
fn on(directory: &TempDir, raw: &str, protocol: &str) -> Vec<String> {
    let filter = if raw.ends_with("11bit") {
        "7E8"
    } else {
        "01200021"
    };
    [
        "listen",
        filter,
        "--raw-protocol",
        raw,
        "--protocol",
        protocol,
        "--frames",
        "10",
        "--duration",
        "300",
        "--capture-dir",
    ]
    .iter()
    .map(|word| word.to_string())
    .chain([directory.path().join("captures").display().to_string()])
    .collect()
}

#[test]
fn a_listen_on_a_bus_whose_bit_rate_no_request_proves_needs_the_statement_about_it() {
    let directory = TempDir::new("listen-unproven");
    // Every medium speed preset, whatever the protocol is, and a high speed preset
    // with a protocol on another bus.
    for (raw, protocol) in [
        ("raw-ms-125-29bit", "hs-can-500"),
        ("raw-ms-125-11bit", "hs-can-500"),
        ("raw-ms-125-29bit", "ms-can-125"),
        ("raw-ms-125-11bit", "ms-can-125"),
        ("raw-ms-125-29bit", "hs-can-250"),
        ("raw-hs-500-29bit", "ms-can-125"),
        ("raw-hs-500-11bit", "hs-can-250"),
        ("raw-hs-500-29bit", "hs-can-250-29bit"),
    ] {
        let directory = TempDir::new(&format!("listen-unproven-{raw}-{protocol}"));
        let words = on(&directory, raw, protocol);
        let outcome = run_words(&words, &[], Fake::new());
        // Not a mistake in the arguments: a refusal, with the code of one.
        assert_eq!(outcome.code, 1, "{raw} {protocol}");
        assert!(outcome.opened.is_none(), "{raw} {protocol}");
        assert!(captures(&directory).is_empty(), "{raw} {protocol}");
        assert!(
            outcome.stderr.starts_with(&format!(
                "error: refused: no request of this tool proves the bit rate of the bus of \
                 {raw} (--protocol is {protocol})."
            )),
            "{raw} {protocol}: {}",
            outcome.stderr
        );
        assert!(
            outcome.stderr.contains(
                "Whether that is the case is for the person at the vehicle to say, with \
                 --unproven-bit-rate: it is not an option to add in order to get past this."
            ),
            "{}",
            outcome.stderr
        );
        assert!(!outcome.stderr.contains("stop:"), "{raw} {protocol}");

        let outcome = run_words(
            &words,
            &["--unproven-bit-rate"],
            Fake::new().hears(Ok(heard(&[], Ended::TimeLimit))),
        );
        assert_eq!(outcome.code, 0, "{raw} {protocol}: {}", outcome.stderr);
        // The risk is said before the adapter is told to listen.
        let risk = outcome.at(
            "no request has proven the bit rate of this bus (--unproven-bit-rate). The \
             adapter manual does not say whether an adapter that only listens can put an \
             error flag on a bus whose frames it cannot decode",
        );
        assert!(risk < outcome.at("listen Listen"), "{raw} {protocol}");
        assert!(outcome.sent.is_empty(), "{raw} {protocol}");
    }
    let words = on(&directory, "raw-ms-125-29bit", "hs-can-500");
    let outcome = run_words(
        &words,
        &["--unproven-bit-rate"],
        Fake::new().hears(Ok(heard(&[], Ended::TimeLimit))),
    );
    assert!(outcome.log[outcome.at("listen Listen")].contains("MsCan125Kbps29Bit"));
    assert!(outcome
        .stdout
        .contains("raw medium speed CAN (pins 3 and 11), 125 kbps"));

    // On the high speed bus of a 500 kbit/s protocol the statement is refused: it
    // would not be true. That is a mistake in the arguments.
    for (raw, protocol) in [
        ("raw-hs-500-29bit", "hs-can-500"),
        ("raw-hs-500-11bit", "hs-can-500"),
        ("raw-hs-500-29bit", "hs-can-500-29bit"),
    ] {
        let outcome = run_words(
            &on(&directory, raw, protocol),
            &["--unproven-bit-rate"],
            Fake::new(),
        );
        assert_eq!(outcome.code, 2, "{raw} {protocol}");
        assert!(outcome.opened.is_none());
        assert!(outcome
            .stderr
            .contains("--unproven-bit-rate does not apply"));
    }
}

#[test]
fn the_request_after_a_listen_is_never_sent_on_the_medium_speed_bus() {
    let directory = TempDir::new("listen-ms-prove");
    for raw in ["raw-ms-125-29bit", "raw-ms-125-11bit", "raw-hs-500-29bit"] {
        for more in [
            &["--prove-read-path"][..],
            &["--prove-read-path", "--unproven-bit-rate"],
        ] {
            let outcome = run_words(&on(&directory, raw, "ms-can-125"), more, Fake::new());
            assert_eq!(outcome.code, 1, "{raw} {more:?}");
            assert!(outcome.opened.is_none(), "{raw} {more:?}");
            assert!(
                outcome.stderr.starts_with(
                    "error: refused: --prove-read-path would send `01 00` on the medium \
                     speed bus of --protocol ms-can-125"
                ),
                "{}",
                outcome.stderr
            );
            assert!(captures(&directory).is_empty());
        }
    }
    // With the protocol of the high speed bus the request goes there, also after a
    // listen on the medium speed bus.
    let fake = Fake::new().hears(Ok(heard(&[], Ended::TimeLimit))).on(
        functional(),
        &[0x01, 0x00],
        &[(0x7E8, SUPPORTED)],
    );
    let outcome = run_words(
        &on(&directory, "raw-ms-125-29bit", "hs-can-500"),
        &["--prove-read-path", "--unproven-bit-rate"],
        fake,
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert_eq!(outcome.sent, [(0x7DF, vec![0x01, 0x00])]);
}

#[test]
fn every_raw_preset_is_on_the_bus_of_the_protocols_with_its_pins_and_bit_rate() {
    use crate::device::{bus_of, raw_bus_of, Wire, RAW_PROTOCOLS};
    let all = [
        (
            "raw-hs-500-11bit",
            RawProtocol::HsCan500Kbps11Bit,
            31,
            Wire::HighSpeed500,
        ),
        (
            "raw-hs-500-29bit",
            RawProtocol::HsCan500Kbps29Bit,
            32,
            Wire::HighSpeed500,
        ),
        (
            "raw-ms-125-11bit",
            RawProtocol::MsCan125Kbps11Bit,
            51,
            Wire::MediumSpeed125,
        ),
        (
            "raw-ms-125-29bit",
            RawProtocol::MsCan125Kbps29Bit,
            52,
            Wire::MediumSpeed125,
        ),
    ];
    assert_eq!(all.len(), RAW_PROTOCOLS.len());
    for (name, raw, preset, wire) in all {
        assert_eq!(crate::device::raw_protocol_named(name), Some(raw));
        assert_eq!(crate::device::raw_protocol_name(raw), name);
        assert_eq!(raw.preset(), preset);
        assert_eq!(raw_bus_of(raw), wire);
        // No name of a raw preset is a name of a protocol.
        assert!(crate::device::PROTOCOLS
            .iter()
            .all(|(known, _)| *known != name));
    }
    for (protocol, wire) in [
        (Protocol::HsCan500Kbps, Wire::HighSpeed500),
        (Protocol::HsCan500Kbps29Bit, Wire::HighSpeed500),
        (Protocol::HsCan250Kbps, Wire::HighSpeed250),
        (Protocol::HsCan250Kbps29Bit, Wire::HighSpeed250),
        (Protocol::MsCan125Kbps, Wire::MediumSpeed125),
    ] {
        assert_eq!(bus_of(protocol), wire);
    }
}

// ---- the session log

#[test]
fn the_session_log_of_a_listen_holds_what_standard_output_holds() {
    let directory = TempDir::new("listen-log");
    let mut words = listen_words(&directory);
    words.push("--prove-read-path".into());
    let masked: Vec<&str> = words.iter().map(String::as_str).collect();
    let fake = || {
        Fake::new()
            .hears(Ok(some_traffic()))
            .on(functional(), &[0x01, 0x00], &[(0x7E8, SUPPORTED)])
    };
    let outcome = obdkit_in(&masked, fake(), &directory.env());
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let events = directory.events();
    check_envelope(&events);
    assert_eq!(
        kinds(&events),
        [
            "command-started",
            "protocol-selected",
            "listen",
            "request",
            "report",
            "command-finished",
        ]
    );
    assert_eq!(events[0]["command"], "listen");
    assert_eq!(events[2]["raw_protocol"], "raw-hs-500-29bit");
    assert_eq!(events[2]["frames"], 4);
    assert_eq!(events[2]["ended"], "time-limit");
    assert_eq!(
        events[2]["filters"],
        json!(["01200021", "18DAF100/1FFFFF00"])
    );
    assert!(events[2]["capture"].as_str().unwrap().ends_with(".raw.rec"));
    assert_eq!(events[3]["request"], "01 00");
    assert_eq!(events[3]["framing_proven"], true);
    assert_eq!(events[4]["text"], outcome.stdout);
    assert_eq!(events[5]["stop"], false);
    let log = std::fs::read_to_string(
        std::fs::read_dir(directory.path().join("sessions"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path(),
    )
    .unwrap();
    no_frame_data_in(&log);

    // With identifiers shown, the log holds the frames like standard output does.
    let directory = TempDir::new("listen-log-shown");
    let mut words = listen_words(&directory);
    words.extend([
        "--prove-read-path".to_string(),
        "--show-identifiers".to_string(),
    ]);
    let shown: Vec<&str> = words.iter().map(String::as_str).collect();
    let outcome = obdkit_in(&shown, fake(), &directory.env());
    let events = directory.events();
    assert_eq!(events[0]["identifiers_shown"], true);
    assert_eq!(events[4]["text"], outcome.stdout);
    assert!(events[4]["text"]
        .as_str()
        .unwrap()
        .contains("5A 5A 5A 46 41 4B 45 46"));
    assert_eq!(events[4]["json"]["frame_data"][1]["data"], "03 E8 7F");
}

#[test]
fn a_listen_says_and_does_the_same_with_and_without_the_session_log() {
    let with_log = TempDir::new("listen-same-log");
    let without = TempDir::new("listen-same");
    let fake = || Fake::new().hears(Ok(some_traffic()));
    let logged = {
        let words = listen_words(&with_log);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        obdkit_in(&words, fake(), &with_log.env())
    };
    let plain = run_words(&listen_words(&without), &[], fake());
    let same = |text: &str, directory: &TempDir| {
        // The capture's name holds the time and its directory differs.
        let file = captures(directory).pop().unwrap().display().to_string();
        text.replace(&file, "CAPTURE")
    };
    assert_eq!(
        same(&logged.stdout, &with_log),
        same(&plain.stdout, &without)
    );
    assert_eq!(logged.stderr, plain.stderr);
    assert_eq!(logged.code, plain.code);
}

// ---- a capture that cannot be kept, and one that is never filled

/// A sink that takes `room` bytes and then nothing.
struct Full {
    taken: Rc<RefCell<Vec<u8>>>,
    room: usize,
}

impl Full {
    fn new(room: usize) -> (Full, Rc<RefCell<Vec<u8>>>) {
        let taken = Rc::new(RefCell::new(Vec::new()));
        (
            Full {
                taken: taken.clone(),
                room,
            },
            taken,
        )
    }
}

impl Write for Full {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut taken = self.taken.borrow_mut();
        let left = self.room - taken.len();
        if left == 0 {
            return Err(std::io::Error::other("no space left on device"));
        }
        let count = left.min(bytes.len());
        taken.extend_from_slice(&bytes[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl crate::listen::CaptureSink for Full {
    fn make_durable(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn plan(prove_read_path: bool) -> crate::listen::ListenPlan {
    crate::listen::ListenPlan::new(
        RawProtocol::HsCan500Kbps29Bit,
        &["01200021".to_string(), "18DAF100/1FFFFF00".to_string()],
        crate::listen::ListenChoices {
            everything: false,
            frames: 100,
            duration_ms: 1000,
            capture_dir: None,
            prove_read_path,
            unproven_bit_rate: false,
        },
    )
    .unwrap()
}

#[test]
fn frames_that_cannot_be_written_end_the_listen_and_stop_the_procedure() {
    let privacy = Privacy::new(false);
    let session = crate::session::Session::off();
    let interrupt = crate::session::Interrupt::default();
    let mut fake = Fake::new().hears(Ok(some_traffic())).on(
        functional(),
        &[0x01, 0x00],
        &[(0x7E8, SUPPORTED)],
    );
    // Room for the first frame line and part of the second.
    let first = "frame 0 01200021 8 5A5A5A46414B4546\n";
    let (full, taken) = Full::new(first.len() + 5);
    let file = crate::listen::CaptureFile::to_sink(Box::new(full), "local/captures/x.raw.rec");
    let (heard, failure) = crate::listen::run(
        &plan(true),
        file,
        &mut fake,
        Protocol::HsCan500Kbps,
        &privacy,
        &session,
        &interrupt,
    )
    .unwrap();
    fake.finish();
    let failure = failure.expect("the capture is not whole");
    assert_eq!(failure.kind, Kind::CaptureLost);
    assert!(failure.stops_the_procedure(false));
    assert_eq!(
        failure.message,
        "the capture could not be written whole: it holds 1 of the 2 frames that were \
         heard, and no end line, so it reads as not confirmed: local/captures/x.raw.rec: no \
         space left on device. On a vehicle this stops the procedure of \
         docs/first-vehicle.md: the listen is not made again to get them."
    );
    // The listen was ended at the frame that could not be written, and nothing was
    // written after the failure: no end line.
    let taken = String::from_utf8(taken.borrow().clone()).unwrap();
    assert_eq!(taken, format!("{first}frame"));
    // The request afterwards is made all the same: whether the read path is back
    // does not depend on the file.
    assert_eq!(fake.sent.len(), 1);
    let mut text = String::new();
    heard.write_text(&mut text, &privacy).unwrap();
    assert!(
        text.contains("2 frames, ended early, before its limits"),
        "{text}"
    );
    assert!(
        text.contains(
            "Capture: NOT written whole: it holds 1 of the frames and no end line: \
             local/captures/x.raw.rec: no space left on device\n"
        ),
        "{text}"
    );
    assert!(text.contains("Frame data is not shown: it can hold identifiers.\n"));
    assert!(text.ends_with("framing proven\n"), "{text}");
    let mut object = serde_json::Map::new();
    heard.json(&mut object, &privacy);
    assert_eq!(object["capture_written"], false);
    assert_eq!(object["frames_in_capture"], 1);

    // Both failures are said when the request fails as well, and the first decides
    // the kind.
    let mut fake = Fake::new()
        .hears(Ok(some_traffic()))
        .on(functional(), &[0x01, 0x00], &[]);
    let file = crate::listen::CaptureFile::to_sink(Box::new(Full::new(0).0), "x.raw.rec");
    let (_, failure) = crate::listen::run(
        &plan(true),
        file,
        &mut fake,
        Protocol::HsCan500Kbps,
        &privacy,
        &session,
        &interrupt,
    )
    .unwrap();
    let failure = failure.unwrap();
    assert_eq!(failure.kind, Kind::CaptureLost);
    assert!(failure.message.contains("it holds 0 of the 1 frame that"));
    assert!(failure.message.contains("no answer; framing not proven"));
}

#[test]
fn a_capture_of_a_listen_that_was_never_made_says_so() {
    // The protocol cannot be selected.
    let directory = TempDir::new("listen-orphan-protocol");
    let mut fake = Fake::new();
    fake.protocol_failure = Some(obdkit_stn::Error::AdapterReset);
    let outcome = run_words(&listen_words(&directory), &[], fake);
    assert_eq!(outcome.code, 1);
    let text = capture_text(&directory);
    let last = text.lines().last().unwrap();
    assert!(
        last.starts_with("failed the adapter restarted and lost its settings"),
        "{text}"
    );
    assert!(!text.contains("\nframe ") && !text.contains("\nended "));

    // The adapter cannot be opened.
    let directory = TempDir::new("listen-orphan-port");
    let words = listen_words(&directory);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run(
        words.iter().map(OsString::from),
        &Env::without_session_log(),
        |_: Option<&str>, _: u32, _: &Privacy| -> Result<Shared, Failure> {
            Err(Failure::new(Kind::Port, "no cu.usbserial-* device found"))
        },
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, 1);
    let text = capture_text(&directory);
    assert_eq!(
        text.lines().last().unwrap(),
        "failed no cu.usbserial-* device found"
    );
}

// ---- being told to stop

fn interrupted_env() -> (Env, crate::session::Interrupt) {
    let env = Env::without_session_log();
    let interrupt = env.interrupt.clone();
    (env, interrupt)
}

#[test]
fn a_listen_that_is_told_to_stop_leaves_in_order_and_sends_nothing_more() {
    let directory = TempDir::new("listen-interrupted");
    let (env, interrupt) = interrupted_env();
    let mut fake = Fake::new().hears(Ok(some_traffic()));
    // The signal arrives while the adapter listens, after two of the four frames. The
    // request afterwards is asked for and is not scripted: sending it would fail the
    // test.
    fake.interrupted_while_listening = Some((2, interrupt.clone()));
    let mut words = listen_words(&directory);
    words.push("--prove-read-path".into());
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let outcome = obdkit_in(&words, fake, &env);
    assert!(interrupt.raised());
    assert_eq!(outcome.code, 1);
    assert!(outcome.sent.is_empty());
    // The listen was ended there, without waiting for its limits. What was heard is
    // kept, confirmed, and reported.
    assert!(
        outcome
            .stdout
            .contains("2 frames, ended early, before its limits (100 frames, 1000 ms)\nConfirmed:"),
        "{}",
        outcome.stdout
    );
    assert!(outcome.stdout.ends_with(
        "Read path check: not made: the command was interrupted, and sends nothing more\n"
    ));
    let text = capture_text(&directory);
    assert_eq!(text.matches("\nframe ").count(), 2, "{text}");
    assert_eq!(text.lines().last().unwrap(), "confirmed stopped-early 2");
    assert!(
        outcome.stderr.contains(
            "error: interrupted: the listen was ended early, its frames are kept, and the \
             adapter is back on hs-can-500. Nothing more was sent."
        ),
        "{}",
        outcome.stderr
    );
    assert!(!outcome.stderr.contains("stop:"));
}

#[test]
fn a_listen_that_is_told_to_stop_before_it_starts_is_not_started() {
    let directory = TempDir::new("listen-interrupted-before");
    let (env, interrupt) = interrupted_env();
    interrupt.raise();
    let words = listen_words(&directory);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    // No listen is scripted.
    let outcome = obdkit_in(&words, Fake::new(), &env);
    assert_eq!(outcome.code, 1);
    assert!(!outcome.log.iter().any(|line| line.starts_with("listen ")));
    assert!(outcome
        .stderr
        .contains("error: interrupted before the listen was started"));
    assert!(capture_text(&directory)
        .lines()
        .last()
        .unwrap()
        .starts_with("failed interrupted before the listen was started"));
}

#[cfg(unix)]
#[test]
fn the_signals_that_end_a_process_are_remembered_instead_once_armed() {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let interrupt = crate::session::Interrupt::default();
    assert!(!interrupt.raised());
    interrupt.arm("told to stop".into()).unwrap();
    for signal in [SIGTERM, SIGINT, SIGHUP] {
        let interrupt = interrupt.clone();
        // Each of these would end the test process if nothing took it.
        signal_hook::low_level::raise(signal).unwrap();
        let waited = std::time::Instant::now();
        while !interrupt.raised() {
            assert!(waited.elapsed() < Duration::from_secs(5), "{signal}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    // A clone is the same flag, and another one is not.
    assert_eq!(interrupt, interrupt.clone());
    assert_ne!(interrupt, crate::session::Interrupt::default());
}

// ---- frames kept as they arrive, and what is confirmed

/// The frames of `some_traffic`, the first `count` of them.
fn first_frames(count: usize) -> Vec<RawFrame> {
    some_traffic().frames.into_iter().take(count).collect()
}

/// A sink that keeps what is written, and what of it was made durable each time.
struct Disk {
    written: Rc<RefCell<Vec<u8>>>,
    durable: Rc<RefCell<Vec<usize>>>,
}

impl Write for Disk {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.written.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl crate::listen::CaptureSink for Disk {
    fn make_durable(&mut self) -> std::io::Result<()> {
        let length = self.written.borrow().len();
        self.durable.borrow_mut().push(length);
        Ok(())
    }
}

#[test]
fn each_frame_is_written_as_it_arrives_and_made_durable_once_a_second() {
    let written = Rc::new(RefCell::new(Vec::new()));
    let durable = Rc::new(RefCell::new(Vec::new()));
    let disk = Disk {
        written: written.clone(),
        durable: durable.clone(),
    };
    let mut file = crate::listen::CaptureFile::to_sink(Box::new(disk), "x.raw.rec");
    let start = std::time::Instant::now();
    let at = |milliseconds: u64| start + Duration::from_millis(milliseconds);
    let frames = first_frames(4);
    let line = |index: usize| {
        let frame: &RawFrame = &frames[index];
        let data: String = frame
            .data
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect();
        format!(
            "frame {} {} {} {data}\n",
            frame.at.as_millis(),
            frame.id,
            frame.data.len()
        )
    };
    // The first frame is written at once, before the next one arrives.
    assert!(file.frame(&frames[0], at(1100)));
    assert_eq!(
        String::from_utf8(written.borrow().clone()).unwrap(),
        line(0)
    );
    // A second has passed since the file was made: it is made durable with it.
    assert_eq!(*durable.borrow(), [line(0).len()]);
    // Within the second after that, frames are written and not synchronised.
    assert!(file.frame(&frames[1], at(1500)));
    file.pause(at(1900));
    assert_eq!(durable.borrow().len(), 1);
    // A pause a second later makes them durable, even with no frame arriving.
    file.pause(at(2100));
    let two = line(0).len() + line(1).len();
    assert_eq!(*durable.borrow(), [line(0).len(), two]);
    // With nothing written since, a pause does nothing.
    file.pause(at(4000));
    assert_eq!(durable.borrow().len(), 2);
    assert!(file.frame(&frames[2], at(4100)));
    assert_eq!(durable.borrow().len(), 3);
    assert_eq!(
        String::from_utf8(written.borrow().clone()).unwrap(),
        format!("{}{}{}", line(0), line(1), line(2))
    );
}

#[test]
fn a_listen_that_is_not_confirmed_keeps_its_frames_and_says_why() {
    let stm = "STM 100";
    let cases: Vec<(&str, WhyUnconfirmed, obdkit_stn::Error, &str, &str)> = vec![
        (
            "buffer",
            WhyUnconfirmed::BufferFull,
            obdkit_stn::Error::Fault {
                command: stm.into(),
                fault: Fault::BufferFull,
            },
            "buffer-full",
            "the adapter's buffer was full, so frames were lost at a place nothing tells",
        ),
        (
            "restart",
            WhyUnconfirmed::Restart,
            obdkit_stn::Error::AdapterReset,
            "restart",
            "the adapter restarted",
        ),
        (
            "cable",
            WhyUnconfirmed::EndNotConfirmed,
            obdkit_stn::Error::Io(std::io::Error::other("unplugged")),
            "end-not-confirmed",
            "the end of the listen was not confirmed",
        ),
        (
            "line",
            WhyUnconfirmed::MalformedLine,
            obdkit_stn::Error::Reassembly(
                obdkit_stn::Detail::quote("012000212ZZZFAKEF")
                    .and(obdkit_stn::Detail::words(": not a CAN frame")),
            ),
            "malformed-line",
            "a line the adapter printed was not a whole frame",
        ),
        (
            "outside",
            WhyUnconfirmed::NotAsked,
            obdkit_stn::Error::UnexpectedReply {
                command: stm.into(),
                reply: obdkit_stn::Detail::words(
                    "a frame from 01200022, which no filter of the call accepts",
                ),
            },
            "frame-not-asked-for",
            "the adapter printed a frame the listen did not ask for",
        ),
    ];
    for (name, why, error, word, words) in cases {
        let directory = TempDir::new(&format!("listen-unconfirmed-{name}"));
        let mut words_of_command = listen_words(&directory);
        // The request afterwards is asked for, and is not made: the adapter is not
        // known to be as the driver believes.
        words_of_command.push("--prove-read-path".into());
        let command: Vec<&str> = words_of_command.iter().map(String::as_str).collect();
        let fake = Fake::new().hears_unconfirmed(first_frames(3), why, error);
        let outcome = obdkit_in(&command, fake, &directory.env());
        assert_eq!(outcome.code, 1, "{name}");
        assert!(outcome.sent.is_empty(), "{name}");
        // The report says how many frames were kept, and that they are not confirmed.
        assert!(
            outcome
                .stdout
                .contains(&format!("3 frames kept, NOT confirmed: {words}")),
            "{name}: {}",
            outcome.stdout
        );
        assert!(
            outcome.stdout.contains(
                "The frames kept are what the adapter printed before that. They are not \
                 confirmed as a whole record of the bus\n"
            ),
            "{name}"
        );
        assert!(outcome.stdout.ends_with(
            "Read path check: not made: the listen was not confirmed, so the adapter is not \
             known to be as the driver believes\n"
        ));
        no_frame_data_in(&outcome.stdout);
        assert_eq!(
            outcome.stderr.lines().last().unwrap(),
            crate::STOP,
            "{name}"
        );
        // The capture holds the frames and ends with why they are not confirmed.
        let text = capture_text(&directory);
        assert_eq!(text.matches("\nframe ").count(), 3, "{name}: {text}");
        let last = text.lines().last().unwrap();
        assert!(
            last.starts_with(&format!("unconfirmed {word} 3 ")),
            "{name}: {last}"
        );
        assert!(!crate::listen::is_confirmed(&text), "{name}");
        let events = directory.events();
        let listen = events
            .iter()
            .find(|event| event["event"] == "listen")
            .unwrap();
        assert_eq!(listen["frames"], 3, "{name}");
        assert_eq!(listen["confirmed"], false, "{name}");
        assert_eq!(listen["not_confirmed_because"], word, "{name}");
        assert_eq!(events.last().unwrap()["stop"], true, "{name}");
        // The same in JSON.
        let directory = TempDir::new(&format!("listen-unconfirmed-json-{name}"));
        let mut words_of_command = listen_words(&directory);
        words_of_command.push("--json".into());
        let command: Vec<&str> = words_of_command.iter().map(String::as_str).collect();
        let fake =
            Fake::new().hears_unconfirmed(first_frames(3), why, obdkit_stn::Error::AdapterReset);
        let outcome = obdkit_in(&command, fake, &directory.env());
        let json = outcome.json();
        assert_eq!(json["frames"], 3, "{name}");
        assert_eq!(json["confirmed"], false, "{name}");
        assert_eq!(json["ended"], Json::Null, "{name}");
        assert_eq!(json["not_confirmed_because"], word, "{name}");
        assert_eq!(json["frames_in_capture"], 3, "{name}");
    }
}

#[test]
fn a_capture_is_confirmed_only_by_its_last_line() {
    let directory = TempDir::new("listen-confirmed");
    let outcome = run_words(
        &listen_words(&directory),
        &[],
        Fake::new().hears(Ok(some_traffic())),
    );
    assert_eq!(outcome.code, 0);
    let text = capture_text(&directory);
    assert!(crate::listen::is_confirmed(&text));
    // Without its end line, or with a part of it, it is not.
    let body = text.trim_end_matches('\n');
    let without = &body[..body.rfind('\n').unwrap() + 1];
    assert!(!crate::listen::is_confirmed(without));
    assert!(!crate::listen::is_confirmed(&text[..text.len() - 1]));
    assert!(!crate::listen::is_confirmed(""));
    assert!(!crate::listen::is_confirmed(&format!("{text}frame 9")));
}

#[test]
fn a_crash_while_listening_leaves_the_frames_heard_and_no_end_line() {
    let directory = TempDir::new("listen-crash");
    let plan = crate::listen::ListenPlan::new(
        RawProtocol::HsCan500Kbps29Bit,
        &["01200021".to_string(), "18DAF100/1FFFFF00".to_string()],
        crate::listen::ListenChoices {
            everything: false,
            frames: 100,
            duration_ms: 1000,
            capture_dir: Some(directory.path().join("captures").display().to_string()),
            prove_read_path: false,
            unproven_bit_rate: false,
        },
    )
    .unwrap();
    let file = plan.open_capture(Protocol::HsCan500Kbps).unwrap();
    let mut fake = Fake::new().hears(Ok(some_traffic()));
    fake.crash_after_frames = Some(2);
    let session = crate::session::Session::off();
    let interrupt = crate::session::Interrupt::default();
    let privacy = Privacy::new(false);
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::listen::run(
            &plan,
            file,
            &mut fake,
            Protocol::HsCan500Kbps,
            &privacy,
            &session,
            &interrupt,
        )
    }));
    assert!(crashed.is_err());
    // The two frames handed over before the crash are in the file, whole, and nothing
    // after them: whatever reads it sees that it is not confirmed.
    let text = capture_text(&directory);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[lines.len() - 2..],
        [
            "frame 0 01200021 8 5A5A5A46414B4546",
            "frame 10 18DAF110 3 03E87F"
        ],
        "{text}"
    );
    assert!(!crate::listen::is_confirmed(&text));
}

#[test]
fn told_to_stop_on_a_quiet_bus_a_listen_ends_at_once() {
    let directory = TempDir::new("listen-interrupted-quiet");
    let (env, interrupt) = interrupted_env();
    let mut fake = Fake::new().hears(Ok(heard(&[], Ended::TimeLimit)));
    fake.interrupted_while_listening = Some((0, interrupt.clone()));
    let words = listen_words(&directory);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let outcome = obdkit_in(&words, fake, &env);
    assert_eq!(outcome.code, 1);
    assert!(outcome
        .stdout
        .contains("0 frames, ended early, before its limits"));
    assert_eq!(
        capture_text(&directory).lines().last().unwrap(),
        "confirmed stopped-early 0"
    );
    assert!(outcome
        .stderr
        .contains("error: interrupted: the listen was ended early"));
    assert!(!outcome.stderr.contains("stop:"));
}
