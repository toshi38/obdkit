//! Checks definitions files and converts OBDb signalsets into them.

use obdkit_defs::obdb::{self, Origin};
use obdkit_defs::Definitions;
use std::process::ExitCode;

const USAGE: &str = "usage: obdkit-defs check FILE
       obdkit-defs import-obdb SIGNALSET --name NAME --reference URL --retrieved YYYY-MM-DD
                   --out FILE [--licence LICENCE]

  check        load a definitions file and say what is in it
  import-obdb  convert an OBDb signalset into a definitions file

  --name       what the signalset covers, for example \"OBDb Volkswagen-e-Golf\"
  --reference  where the signalset was fetched from
  --retrieved  the day it was fetched
  --licence    the licence of the repository it came from (default CC-BY-SA-4.0)
  --out        the file to write. OBDb data is not ours to relicense: keep the result
               under local/data/, which git ignores";

/// The licence of the OBDb vehicle repositories.
const OBDB_LICENCE: &str = "CC-BY-SA-4.0";

#[derive(Debug, PartialEq)]
enum Action {
    Check {
        file: String,
    },
    ImportObdb {
        signalset: String,
        origin: Origin,
        out: String,
    },
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match parse(&args).and_then(run) {
        Ok(summary) => {
            print!("{summary}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn parse(args: &[String]) -> Result<Action, String> {
    let mut args = args.iter();
    let action = args.next().ok_or(USAGE)?;
    let input = args
        .next()
        .filter(|input| !input.starts_with("--"))
        .ok_or(format!("{action} needs a file\n{USAGE}"))?
        .clone();
    match action.as_str() {
        "check" => match args.next() {
            None => Ok(Action::Check { file: input }),
            Some(extra) => Err(format!("unexpected argument `{extra}`")),
        },
        "import-obdb" => {
            let (mut name, mut reference, mut retrieved, mut out) = (None, None, None, None);
            let mut licence = OBDB_LICENCE.to_owned();
            while let Some(flag) = args.next() {
                let value = args.next().ok_or(format!("{flag} needs a value"))?.clone();
                match flag.as_str() {
                    "--name" => name = Some(value),
                    "--reference" => reference = Some(value),
                    "--retrieved" => retrieved = Some(value),
                    "--licence" => licence = value,
                    "--out" => out = Some(value),
                    other => return Err(format!("unknown option `{other}`")),
                }
            }
            Ok(Action::ImportObdb {
                signalset: input,
                origin: Origin {
                    name: name.ok_or("--name is required")?,
                    reference: reference.ok_or("--reference is required")?,
                    licence,
                    retrieved: retrieved.ok_or("--retrieved is required")?,
                },
                out: out.ok_or("--out is required")?,
            })
        }
        other => Err(format!("unknown action `{other}`\n{USAGE}")),
    }
}

fn run(action: Action) -> Result<String, String> {
    let read =
        |path: &str| std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"));
    match action {
        Action::Check { file } => {
            let definitions = Definitions::from_json(&read(&file)?)
                .map_err(|error| format!("{file}: {error}"))?;
            Ok(format!(
                "{}: {} control units, {} values, {} trouble codes from {} sources\n",
                definitions.title,
                definitions.control_units.len(),
                definitions.values.len(),
                definitions.trouble_codes.len(),
                definitions.sources.len()
            ))
        }
        Action::ImportObdb {
            signalset,
            origin,
            out,
        } => {
            let result = obdb::import(&read(&signalset)?, &origin)
                .map_err(|error| format!("{signalset}: {error}"))?;
            let text = result
                .definitions
                .to_json()
                .map_err(|error| error.to_string())?;
            std::fs::write(&out, text).map_err(|error| format!("{out}: {error}"))?;
            Ok(format!("{}wrote {out}\n", result.report))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn check_takes_one_file() {
        assert_eq!(
            parse(&args("check defs.json")),
            Ok(Action::Check {
                file: "defs.json".into()
            })
        );
        assert!(parse(&args("check")).is_err());
        assert!(parse(&args("check a.json b.json")).is_err());
    }

    #[test]
    fn import_needs_the_whole_origin() {
        let full = "import-obdb in.json --name OBDb-Example --reference https://example.org/x \
                    --retrieved 2026-03-04 --out out.json";
        assert_eq!(
            parse(&args(full)),
            Ok(Action::ImportObdb {
                signalset: "in.json".into(),
                origin: Origin {
                    name: "OBDb-Example".into(),
                    reference: "https://example.org/x".into(),
                    licence: "CC-BY-SA-4.0".into(),
                    retrieved: "2026-03-04".into(),
                },
                out: "out.json".into(),
            })
        );
        for missing in ["--name", "--reference", "--retrieved", "--out"] {
            let words: Vec<String> = args(full);
            let at = words.iter().position(|word| word == missing).unwrap();
            let mut without = words.clone();
            without.drain(at..at + 2);
            assert_eq!(
                parse(&without),
                Err(format!("{missing} is required")),
                "{missing}"
            );
        }
        let Ok(Action::ImportObdb { origin, .. }) = parse(&args(&format!("{full} --licence MIT")))
        else {
            panic!("should parse");
        };
        assert_eq!(origin.licence, "MIT");
    }

    #[test]
    fn bad_arguments_are_refused() {
        assert!(parse(&[]).is_err());
        assert!(parse(&args("export defs.json")).is_err());
        assert!(parse(&args("import-obdb --name x")).is_err());
        assert!(parse(&args("import-obdb in.json --name")).is_err());
        assert!(parse(&args("import-obdb in.json --force yes")).is_err());
    }

    #[test]
    fn a_signalset_is_converted_and_the_result_checks() {
        let dir = std::env::temp_dir().join(format!("obdkit-defs-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.json").to_string_lossy().into_owned();
        let signalset = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/obdb_signalset.json"
        );
        let summary = run(Action::ImportObdb {
            signalset: signalset.into(),
            origin: Origin {
                name: "OBDb Example-EV".into(),
                reference: "https://example.org/x".into(),
                licence: OBDB_LICENCE.into(),
                retrieved: "2026-03-04".into(),
            },
            out: out.clone(),
        })
        .unwrap();
        assert!(summary.starts_with("8 values imported from 3 commands, 0 entries skipped\n"));
        assert_eq!(
            run(Action::Check { file: out.clone() }).unwrap(),
            "OBDb Example-EV: 3 control units, 8 values, 0 trouble codes from 1 sources\n"
        );

        // A bad origin writes nothing.
        let untouched = dir.join("untouched.json").to_string_lossy().into_owned();
        let result = run(Action::ImportObdb {
            signalset: signalset.into(),
            origin: Origin {
                name: "OBDb Example-EV".into(),
                reference: "https://example.org/x".into(),
                licence: OBDB_LICENCE.into(),
                retrieved: "last week".into(),
            },
            out: untouched.clone(),
        });
        assert!(result.is_err());
        assert!(!std::path::Path::new(&untouched).exists());
        assert!(run(Action::Check { file: untouched }).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn check_reports_why_a_file_is_refused() {
        let example = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/example.json");
        assert_eq!(
            run(Action::Check {
                file: example.into()
            })
            .unwrap(),
            "Example electric vehicle: 2 control units, 3 values, 2 trouble codes from 2 sources\n"
        );
        let signalset = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/obdb_signalset.json"
        );
        let error = run(Action::Check {
            file: signalset.into(),
        })
        .unwrap_err();
        assert!(error.contains("not a definitions file"), "{error}");
    }
}
