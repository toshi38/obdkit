//! Talks to an OBDLink adapter: `info` prints what it is, `probe` sends one OBD request.

use obdkit_stn::{Adapter, CanTarget, Error, Protocol, ReadRequest};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: obdkit-adapter <info|probe> [--port DEVICE] [--baud RATE]

  info    print the adapter's identity, supply voltage and selected protocol
  probe   ask for supported OBD PIDs (service 01, PID 00) on 500 kbps CAN

  --port  serial device (default: the only /dev/cu.usbserial-* device)
  --baud  baud rate the adapter is set to (default 115200)";

#[derive(Debug, PartialEq)]
enum Action {
    Info,
    Probe,
}

#[derive(Debug, PartialEq)]
struct Options {
    action: Action,
    port: Option<String>,
    baud: u32,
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
        Some(other) => return Err(format!("unknown action `{other}`\n{USAGE}")),
        None => return Err(USAGE.into()),
    };
    let mut options = Options {
        action,
        port: None,
        baud: 115_200,
    };
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--port" => options.port = Some(value.clone()),
            "--baud" => {
                options.baud = match value.parse() {
                    Ok(baud) if baud > 0 => baud,
                    _ => return Err(format!("bad baud rate `{value}`")),
                }
            }
            _ => return Err(format!("unknown option `{flag}`\n{USAGE}")),
        }
    }
    Ok(options)
}

fn run(options: Options) -> Result<(), String> {
    let port = match options.port {
        Some(port) => port,
        None => find_port(Path::new("/dev"))?,
    };
    let mut adapter =
        Adapter::open(&port, options.baud).map_err(|error| format!("{port}: {error}"))?;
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
    }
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
                baud: 115_200
            }
        );
        assert_eq!(
            parse(&args(&["probe", "--baud", "500000", "--port", "/dev/x"])).unwrap(),
            Options {
                action: Action::Probe,
                port: Some("/dev/x".into()),
                baud: 500_000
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
