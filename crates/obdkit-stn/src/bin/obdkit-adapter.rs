//! Talks to an OBDLink adapter: `info` prints what it is, `probe` sends one OBD request.

use obdkit_stn::recording::scrub;
use obdkit_stn::{Adapter, CanId, CanTarget, Error, Protocol, ReadRequest};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str =
    "usage: obdkit-adapter <info|probe|run SCENARIO> [--port DEVICE] [--baud RATE] [--record FILE]
       obdkit-adapter scrub RAW FIXTURE

  info    print the adapter's identity, supply voltage and selected protocol
  probe   ask for supported OBD PIDs (service 01, PID 00) on 500 kbps CAN
  run     go through a fixed sequence of calls and print how each one ended:
            probe-29bit  the probe on 500 kbps CAN with 29-bit identifiers
            unit         one request to the control unit at 7E0, then close the protocol
            unit-29bit   the same to the control unit at 18DA10F1
            timing       the probe with a longer response timeout and adaptive timing off
            reset        select a protocol, initialise again, ask what is selected
  scrub   make a fixture that can be published out of the raw recording RAW

  --port    serial device (default: the only /dev/cu.usbserial-* device)
  --baud    baud rate the adapter is set to (default 115200)
  --record  write every byte sent and received to FILE, which must not exist yet.
            The file holds the adapter's serial number and whatever a vehicle sends:
            keep it under local/";

#[derive(Debug, PartialEq, Clone, Copy)]
enum Scenario {
    Probe29Bit,
    Unit,
    Unit29Bit,
    Timing,
    Reset,
}

#[derive(Debug, PartialEq)]
enum Action {
    Info,
    Probe,
    Run(Scenario),
    Scrub { raw: String, fixture: String },
}

#[derive(Debug, PartialEq)]
struct Options {
    action: Action,
    port: Option<String>,
    baud: u32,
    record: Option<String>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    // Nothing is opened, and so nothing is sent to any device, until the arguments parse.
    match parse(&args).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut args = args.iter();
    let action = match args.next().map(String::as_str) {
        Some("info") => Action::Info,
        Some("probe") => Action::Probe,
        Some("run") => Action::Run(match args.next().map(String::as_str) {
            Some("probe-29bit") => Scenario::Probe29Bit,
            Some("unit") => Scenario::Unit,
            Some("unit-29bit") => Scenario::Unit29Bit,
            Some("timing") => Scenario::Timing,
            Some("reset") => Scenario::Reset,
            Some(other) => return Err(format!("unknown scenario `{other}`\n{USAGE}")),
            None => return Err(format!("run needs a scenario\n{USAGE}")),
        }),
        Some("scrub") => match (args.next(), args.next()) {
            (Some(raw), Some(fixture)) => Action::Scrub {
                raw: raw.clone(),
                fixture: fixture.clone(),
            },
            _ => return Err(format!("scrub needs two files\n{USAGE}")),
        },
        Some(other) => return Err(format!("unknown action `{other}`\n{USAGE}")),
        None => return Err(USAGE.into()),
    };
    let mut options = Options {
        action,
        port: None,
        baud: 115_200,
        record: None,
    };
    while let Some(flag) = args.next() {
        if matches!(options.action, Action::Scrub { .. }) {
            return Err(format!("scrub takes two files and nothing else\n{USAGE}"));
        }
        let value = args.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--port" => options.port = Some(value.clone()),
            "--baud" => {
                options.baud = match value.parse() {
                    Ok(baud) if baud > 0 => baud,
                    _ => return Err(format!("bad baud rate `{value}`")),
                }
            }
            "--record" => options.record = Some(value.clone()),
            _ => return Err(format!("unknown option `{flag}`\n{USAGE}")),
        }
    }
    Ok(options)
}

fn run(options: Options) -> Result<(), String> {
    if let Action::Scrub { raw, fixture } = &options.action {
        return scrub_file(Path::new(raw), Path::new(fixture));
    }
    let port = match options.port {
        Some(port) => port,
        None => find_port(Path::new("/dev"))?,
    };
    let mut adapter = match &options.record {
        Some(file) => Adapter::open_recording(&port, options.baud, Path::new(file)),
        None => Adapter::open(&port, options.baud),
    }
    .map_err(|error| format!("{port}: {error}"))?;
    match options.action {
        Action::Info => {
            let identity = adapter.identity().map_err(text)?;
            println!("Device:    {}", identity.device);
            println!("Firmware:  {}", identity.firmware);
            println!("Serial #:  {}", identity.serial);
            println!("Voltage:   {:.1} V", adapter.voltage().map_err(text)?);
            println!(
                "Protocol:  {}",
                adapter.protocol_description().map_err(text)?
            );
        }
        Action::Probe => {
            adapter.set_protocol(Protocol::HsCan500Kbps).map_err(text)?;
            let request = ReadRequest::new(&[0x01, 0x00]).map_err(text)?;
            let answers = adapter
                .can_request(&CanTarget::obd_functional(), &request)
                .map_err(text)?;
            if answers.is_empty() {
                println!("no answer");
            }
            for answer in answers {
                let bytes: Vec<String> = answer
                    .data
                    .iter()
                    .map(|byte| format!("{byte:02X}"))
                    .collect();
                println!("{:03X}: {}", answer.id, bytes.join(" "));
            }
        }
        Action::Run(scenario) => play(&mut adapter, scenario).map_err(text)?,
        Action::Scrub { .. } => unreachable!("handled before a port is opened"),
    }
    Ok(())
}

/// Goes through a scenario, printing how each call ended. A call that fails does not end
/// the scenario: with no bus attached, a request is expected to end in a CAN error.
fn play(adapter: &mut Adapter, scenario: Scenario) -> Result<(), Error> {
    let supported_pids = ReadRequest::new(&[0x01, 0x00])?;
    match scenario {
        Scenario::Probe29Bit => {
            said(
                "select 500 kbps CAN with 29-bit identifiers",
                adapter.set_protocol(Protocol::HsCan500Kbps29Bit),
            );
            said(
                "request 01 00 to everyone",
                adapter.can_request(&CanTarget::obd_functional_29bit(), &supported_pids),
            );
        }
        Scenario::Unit | Scenario::Unit29Bit => {
            let (protocol, request, response) = if scenario == Scenario::Unit {
                (Protocol::HsCan500Kbps, CanId::new(0x7E0), CanId::new(0x7E8))
            } else {
                (
                    Protocol::HsCan500Kbps29Bit,
                    CanId::extended(0x18DA10F1),
                    CanId::extended(0x18DAF110),
                )
            };
            let unit = CanTarget::physical(
                request.expect("an identifier in range"),
                response.expect("an identifier in range"),
            )?;
            said("select the protocol", adapter.set_protocol(protocol));
            said(
                "request 01 00 to one control unit",
                adapter.can_request(&unit, &supported_pids),
            );
            said("close the protocol", adapter.close_protocol());
        }
        Scenario::Timing => {
            said(
                "select 500 kbps CAN",
                adapter.set_protocol(Protocol::HsCan500Kbps),
            );
            said(
                "response timeout 1000 ms",
                adapter.set_response_timeout(1000),
            );
            said("adaptive timing off", adapter.set_adaptive_timing(false));
            said(
                "request 01 00 to everyone",
                adapter.can_request(&CanTarget::obd_functional(), &supported_pids),
            );
            said("adaptive timing on", adapter.set_adaptive_timing(true));
            said("response timeout 102 ms", adapter.set_response_timeout(102));
            said("close the protocol", adapter.close_protocol());
        }
        Scenario::Reset => {
            said(
                "select 500 kbps CAN",
                adapter.set_protocol(Protocol::HsCan500Kbps),
            );
            said("selected protocol", adapter.protocol_description());
            said("initialise again", adapter.reinitialise());
            said("selected protocol", adapter.protocol_description());
            said("voltage", adapter.voltage());
        }
    }
    Ok(())
}

fn said<T: std::fmt::Debug>(what: &str, result: Result<T, Error>) {
    match result {
        Ok(value) => println!("{what}: {value:?}"),
        Err(error) => println!("{what}: error: {error}"),
    }
}

/// Scrubs the recording in `raw` into `fixture`, or leaves `fixture` unwritten.
fn scrub_file(raw: &Path, fixture: &Path) -> Result<(), String> {
    let recording = std::fs::read_to_string(raw)
        .map_err(|error| format!("cannot read {}: {error}", raw.display()))?;
    let scrubbed = scrub(&recording).map_err(|refused| format!("{}: {refused}", raw.display()))?;
    std::fs::write(fixture, &scrubbed.text)
        .map_err(|error| format!("cannot write {}: {error}", fixture.display()))?;
    for line in &scrubbed.replaced {
        println!("replaced: {line}");
    }
    println!(
        "{}: {} replaced",
        fixture.display(),
        match scrubbed.replaced.len() {
            1 => "1 value".to_string(),
            count => format!("{count} values"),
        }
    );
    Ok(())
}

fn text(error: Error) -> String {
    error.to_string()
}

/// The only `cu.usbserial-*` device in `directory`, if there is exactly one.
fn find_port(directory: &Path) -> Result<String, String> {
    let mut found: Vec<String> = std::fs::read_dir(directory)
        .map_err(|error| format!("cannot list {}: {error}", directory.display()))?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("cu.usbserial-"))
        .map(|name| directory.join(name).display().to_string())
        .collect();
    found.sort();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err("no cu.usbserial-* device found; plug the adapter in or pass --port".into()),
        _ => Err(format!(
            "several serial devices found, pass --port: {}",
            found.join(", ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn parses_actions_and_options() {
        assert_eq!(
            parse(&args(&["info"])).unwrap(),
            Options {
                action: Action::Info,
                port: None,
                baud: 115_200,
                record: None
            }
        );
        assert_eq!(
            parse(&args(&["probe", "--baud", "500000", "--port", "/dev/x"])).unwrap(),
            Options {
                action: Action::Probe,
                port: Some("/dev/x".into()),
                baud: 500_000,
                record: None
            }
        );
        assert_eq!(
            parse(&args(&[
                "run",
                "unit-29bit",
                "--record",
                "local/captures/x.rec"
            ]))
            .unwrap(),
            Options {
                action: Action::Run(Scenario::Unit29Bit),
                port: None,
                baud: 115_200,
                record: Some("local/captures/x.rec".into())
            }
        );
        for (name, scenario) in [
            ("probe-29bit", Scenario::Probe29Bit),
            ("unit", Scenario::Unit),
            ("unit-29bit", Scenario::Unit29Bit),
            ("timing", Scenario::Timing),
            ("reset", Scenario::Reset),
        ] {
            assert_eq!(
                parse(&args(&["run", name])).unwrap().action,
                Action::Run(scenario)
            );
        }
        assert_eq!(
            parse(&args(&["scrub", "raw.rec", "fixture.rec"]))
                .unwrap()
                .action,
            Action::Scrub {
                raw: "raw.rec".into(),
                fixture: "fixture.rec".into()
            }
        );
    }

    #[test]
    fn refuses_bad_arguments() {
        for bad in [
            &[][..],
            &["flash"],
            &["--port", "/dev/x"],
            &["info", "--port"],
            &["info", "--baud", "fast"],
            &["info", "--baud", "0"],
            &["info", "--speed", "9600"],
            &["info", "extra"],
            &["info", "--record"],
            &["run"],
            &["run", "flash"],
            &["run", "--port", "/dev/x"],
            &["scrub"],
            &["scrub", "raw.rec"],
            &["scrub", "raw.rec", "fixture.rec", "more"],
            &["scrub", "raw.rec", "fixture.rec", "--port", "/dev/x"],
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn finds_the_port_only_when_there_is_exactly_one() {
        let directory =
            std::env::temp_dir().join(format!("obdkit-find-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        assert!(find_port(&directory)
            .unwrap_err()
            .contains("no cu.usbserial"));

        std::fs::write(directory.join("cu.Bluetooth-Incoming-Port"), b"").unwrap();
        std::fs::write(directory.join("tty.usbserial-A"), b"").unwrap();
        std::fs::write(directory.join("cu.usbserial-A"), b"").unwrap();
        assert_eq!(
            find_port(&directory).unwrap(),
            directory.join("cu.usbserial-A").display().to_string()
        );

        std::fs::write(directory.join("cu.usbserial-B"), b"").unwrap();
        let several = find_port(&directory).unwrap_err();
        assert!(several.contains("cu.usbserial-A") && several.contains("cu.usbserial-B"));
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(find_port(&directory).unwrap_err().contains("cannot list"));
    }
}
