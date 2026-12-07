//! Tells the tool which commit it was built from, for the digest of a write plan
//! (`docs/write-gate.md`, G5.1): `OBDKIT_COMMIT` is the commit, with `-dirty` behind
//! it when tracked files differ from it, or `unknown` when git cannot say. Only a
//! build from a commit with unchanged sources executes a plan.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() {
    let commit = match git(&["rev-parse", "HEAD"]) {
        Some(commit) if commit.len() == 40 => {
            match git(&["status", "--porcelain", "--untracked-files=no"]) {
                Some(changes) if changes.is_empty() => commit,
                Some(_) => format!("{commit}-dirty"),
                None => "unknown".to_owned(),
            }
        }
        _ => "unknown".to_owned(),
    };
    println!("cargo:rustc-env=OBDKIT_COMMIT={commit}");
    // Built again when the commit, the index or a source of the workspace changes.
    if let Some(directory) = git(&["rev-parse", "--absolute-git-dir"]) {
        for file in ["HEAD", "index", "logs/HEAD"] {
            println!("cargo:rerun-if-changed={directory}/{file}");
        }
    }
    for path in [
        "build.rs",
        "Cargo.toml",
        "src",
        "../obdkit-stn",
        "../obdkit-diag",
        "../obdkit-defs",
        "../../Cargo.toml",
        "../../Cargo.lock",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
}
