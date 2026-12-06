//! Checks definitions files and converts OBDb signalsets into them.

use obdkit_defs::obdb::{self, Origin};
use obdkit_defs::Definitions;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const USAGE: &str = "usage: obdkit-defs check FILE
       obdkit-defs import-obdb SIGNALSET --name NAME --reference URL --retrieved YYYY-MM-DD
                   --out FILE [--licence LICENCE] [--force]

  check        load a definitions file and say what is in it
  import-obdb  convert an OBDb signalset into a definitions file

  --name       what the signalset covers, for example \"OBDb Volkswagen-e-Golf\"
  --reference  where the signalset was fetched from
  --retrieved  the day it was fetched
  --licence    the licence of the repository it came from (default CC-BY-SA-4.0)
  --out        the file to write. OBDb data is not ours to relicense: keep the result
               under local/data/, which git ignores
  --force      replace the output file if it exists";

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
        force: bool,
    },
}

fn main() -> ExitCode {
    match text_arguments(std::env::args_os().skip(1)).and_then(|args| {
        if args.iter().any(|arg| arg == "--help" || arg == "-h") {
            return Ok(format!("{USAGE}\n"));
        }
        parse(&args).and_then(run)
    }) {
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

/// The arguments as text. One that is not Unicode is refused.
fn text_arguments(args: impl Iterator<Item = OsString>) -> Result<Vec<String>, String> {
    args.map(|arg| {
        arg.into_string()
            .map_err(|arg| format!("the argument {arg:?} is not Unicode text"))
    })
    .collect()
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
            let (mut licence, mut force) = (None, false);
            while let Some(flag) = args.next() {
                let slot = match flag.as_str() {
                    "--force" if force => return Err("--force is given twice".into()),
                    "--force" => {
                        force = true;
                        continue;
                    }
                    "--name" => &mut name,
                    "--reference" => &mut reference,
                    "--retrieved" => &mut retrieved,
                    "--licence" => &mut licence,
                    "--out" => &mut out,
                    other => return Err(format!("unknown option `{other}`")),
                };
                let value = args.next().ok_or(format!("{flag} needs a value"))?;
                if slot.replace(value.clone()).is_some() {
                    return Err(format!("{flag} is given twice"));
                }
            }
            Ok(Action::ImportObdb {
                signalset: input,
                origin: Origin {
                    name: name.ok_or("--name is required")?,
                    reference: reference.ok_or("--reference is required")?,
                    licence: licence.unwrap_or_else(|| OBDB_LICENCE.to_owned()),
                    retrieved: retrieved.ok_or("--retrieved is required")?,
                },
                out: out.ok_or("--out is required")?,
                force,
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
            force,
        } => {
            let result = obdb::import(&read(&signalset)?, &origin)
                .map_err(|error| format!("{signalset}: {error}"))?;
            let text = result
                .definitions
                .to_json()
                .map_err(|error| error.to_string())?;
            let destination = resolve(Path::new(&out))?;
            if destination == resolve(Path::new(&signalset))? {
                return Err(format!("{out} is the signalset itself, it is not replaced"));
            }
            let mut options = std::fs::OpenOptions::new();
            if force {
                options.write(true).create(true).truncate(true);
            } else {
                options.write(true).create_new(true);
            }
            let mut file = options.open(&out).map_err(|error| match error.kind() {
                std::io::ErrorKind::AlreadyExists => {
                    format!("{out} exists. Give --force to replace it")
                }
                _ => format!("{out}: {error}"),
            })?;
            file.write_all(text.as_bytes())
                .map_err(|error| format!("{out}: {error}"))?;
            let mut summary = format!("{}wrote {out}\n", result.report);
            if in_tracked_tree(&destination) == Some(true) {
                summary.push_str(&format!(
                    "warning: {out} is in a git work tree and git does not ignore it. A \
                     converted signalset keeps its source's licence, so do not commit it: \
                     keep it under an ignored path such as local/data/\n"
                ));
            }
            Ok(summary)
        }
    }
}

/// The absolute path a file has or would have, with links in its directory followed.
fn resolve(path: &Path) -> Result<PathBuf, String> {
    let problem = |error: std::io::Error| format!("{}: {error}", path.display());
    if path.exists() {
        return path.canonicalize().map_err(problem);
    }
    let name = path
        .file_name()
        .ok_or(format!("{} does not name a file", path.display()))?;
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    Ok(directory.canonicalize().map_err(problem)?.join(name))
}

/// Whether `file` is inside a git work tree and not ignored there. `None` when git cannot
/// say: it is not installed, or the file is not in a work tree.
fn in_tracked_tree(file: &Path) -> Option<bool> {
    let directory = file.parent()?;
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(args)
            .output()
            .ok()
    };
    let inside = git(&["rev-parse", "--is-inside-work-tree"])?;
    if !inside.status.success() || inside.stdout.trim_ascii() != b"true" {
        return None;
    }
    let ignored = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["check-ignore", "--quiet", "--"])
        .arg(file)
        .status()
        .ok()?;
    // 0: ignored. 1: not ignored. Anything else: git could not tell.
    match ignored.code() {
        Some(0) => Some(false),
        Some(1) => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIGNALSET: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/obdb_signalset.json"
    );

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    /// A new, empty directory for one test, with links in its path followed.
    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("obdkit-defs-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn import_to(signalset: &Path, out: &Path, force: bool) -> Result<String, String> {
        run(Action::ImportObdb {
            signalset: signalset.to_string_lossy().into_owned(),
            origin: Origin {
                name: "OBDb Example-EV".into(),
                reference: "https://example.org/x".into(),
                licence: OBDB_LICENCE.into(),
                retrieved: "2026-03-04".into(),
            },
            out: out.to_string_lossy().into_owned(),
            force,
        })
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

    const FULL: &str = "import-obdb in.json --name OBDb-Example --reference https://example.org/x \
                        --retrieved 2026-03-04 --out out.json";

    #[test]
    fn import_needs_the_whole_origin() {
        assert_eq!(
            parse(&args(FULL)),
            Ok(Action::ImportObdb {
                signalset: "in.json".into(),
                origin: Origin {
                    name: "OBDb-Example".into(),
                    reference: "https://example.org/x".into(),
                    licence: "CC-BY-SA-4.0".into(),
                    retrieved: "2026-03-04".into(),
                },
                out: "out.json".into(),
                force: false,
            })
        );
        for missing in ["--name", "--reference", "--retrieved", "--out"] {
            let mut without = args(FULL);
            let at = without.iter().position(|word| word == missing).unwrap();
            without.drain(at..at + 2);
            assert_eq!(
                parse(&without),
                Err(format!("{missing} is required")),
                "{missing}"
            );
        }
        let Ok(Action::ImportObdb { origin, force, .. }) =
            parse(&args(&format!("{FULL} --force --licence MIT")))
        else {
            panic!("should parse");
        };
        assert_eq!(origin.licence, "MIT");
        assert!(force);
    }

    #[test]
    fn a_repeated_option_is_refused() {
        for (extra, flag) in [
            ("--name Other", "--name"),
            ("--reference other", "--reference"),
            ("--retrieved 2026-03-05", "--retrieved"),
            ("--out other.json", "--out"),
            ("--licence MIT --licence MIT", "--licence"),
            ("--force --force", "--force"),
        ] {
            assert_eq!(
                parse(&args(&format!("{FULL} {extra}"))),
                Err(format!("{flag} is given twice")),
                "{extra}"
            );
        }
    }

    #[test]
    fn bad_arguments_are_refused() {
        assert!(parse(&[]).is_err());
        assert!(parse(&args("export defs.json")).is_err());
        assert!(parse(&args("import-obdb --name x")).is_err());
        assert!(parse(&args("import-obdb in.json --name")).is_err());
        assert!(parse(&args("import-obdb in.json --overwrite yes")).is_err());
        assert!(parse(&args("check defs.json --force")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn an_argument_that_is_not_unicode_is_an_error_not_a_panic() {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![b'a', 0xFF, b'b']);
        let error = text_arguments([OsString::from("check"), bad].into_iter()).unwrap_err();
        assert!(error.contains("is not Unicode text"), "{error}");
        assert_eq!(
            text_arguments([OsString::from("check"), OsString::from("a.json")].into_iter()),
            Ok(args("check a.json"))
        );
    }

    #[test]
    fn a_signalset_is_converted_and_the_result_checks() {
        let dir = scratch("convert");
        let out = dir.join("out.json");
        let summary = import_to(Path::new(SIGNALSET), &out, false).unwrap();
        assert!(summary.starts_with("8 values imported from 3 commands, 0 entries skipped\n"));
        assert_eq!(
            run(Action::Check {
                file: out.to_string_lossy().into_owned()
            })
            .unwrap(),
            "OBDb Example-EV: 3 control units, 8 values, 0 trouble codes from 1 sources\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_import_writes_nothing() {
        let dir = scratch("failed");
        let out = dir.join("untouched.json");
        let result = run(Action::ImportObdb {
            signalset: SIGNALSET.into(),
            origin: Origin {
                name: "OBDb Example-EV".into(),
                reference: "https://example.org/x".into(),
                licence: OBDB_LICENCE.into(),
                retrieved: "last week".into(),
            },
            out: out.to_string_lossy().into_owned(),
            force: true,
        });
        assert!(result.is_err());
        assert!(!out.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_existing_file_is_only_replaced_with_force() {
        let dir = scratch("force");
        let out = dir.join("out.json");
        std::fs::write(&out, "mine").unwrap();
        let error = import_to(Path::new(SIGNALSET), &out, false).unwrap_err();
        assert!(
            error.ends_with("exists. Give --force to replace it"),
            "{error}"
        );
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "mine");

        import_to(Path::new(SIGNALSET), &out, true).unwrap();
        let written = std::fs::read_to_string(&out).unwrap();
        assert!(Definitions::from_json(&written).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_signalset_is_never_replaced_by_its_own_conversion() {
        let dir = scratch("same");
        let signalset = dir.join("default.json");
        std::fs::copy(SIGNALSET, &signalset).unwrap();
        let original = std::fs::read_to_string(&signalset).unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        // The same file, named directly and by a path that wanders.
        for out in [signalset.clone(), dir.join("sub/../default.json")] {
            for force in [false, true] {
                let error = import_to(&signalset, &out, force).unwrap_err();
                assert!(
                    error.ends_with("is the signalset itself, it is not replaced"),
                    "{error}"
                );
                assert_eq!(std::fs::read_to_string(&signalset).unwrap(), original);
            }
        }
        #[cfg(unix)]
        {
            let link = dir.join("link.json");
            std::os::unix::fs::symlink(&signalset, &link).unwrap();
            let error = import_to(&signalset, &link, true).unwrap_err();
            assert!(
                error.ends_with("is the signalset itself, it is not replaced"),
                "{error}"
            );
            assert_eq!(std::fs::read_to_string(&signalset).unwrap(), original);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn writing_into_a_work_tree_outside_an_ignored_path_warns() {
        let dir = scratch("git");
        let git = |args: &[&str]| {
            let status = Command::new("git").arg("-C").arg(&dir).args(args).status();
            assert!(status.is_ok_and(|status| status.success()), "git {args:?}");
        };
        // Outside any work tree: nothing to warn about.
        assert_eq!(in_tracked_tree(&dir.join("out.json")), None);
        git(&["init", "--quiet"]);
        std::fs::write(dir.join(".gitignore"), "/local/\n").unwrap();
        std::fs::create_dir_all(dir.join("local/data")).unwrap();
        std::fs::create_dir_all(dir.join("docs")).unwrap();

        let ignored = dir.join("local/data/out.json");
        assert_eq!(in_tracked_tree(&ignored), Some(false));
        let summary = import_to(Path::new(SIGNALSET), &ignored, false).unwrap();
        assert!(!summary.contains("warning"), "{summary}");

        let tracked = dir.join("docs/out.json");
        assert_eq!(in_tracked_tree(&tracked), Some(true));
        let summary = import_to(Path::new(SIGNALSET), &tracked, false).unwrap();
        assert!(summary.contains("wrote "), "{summary}");
        assert!(
            summary.contains("warning: ") && summary.contains("git does not ignore it"),
            "{summary}"
        );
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
        let error = run(Action::Check {
            file: SIGNALSET.into(),
        })
        .unwrap_err();
        assert!(error.contains("not a definitions file"), "{error}");
    }
}
