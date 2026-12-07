//! Files that hold data of a vehicle: the session log, a capture, the record store of
//! the write gate, the record of the first vehicle procedure ([`procedure`]). Each is
//! made only where git does not track it, under `local/` or outside any work tree, and
//! the store's and the record's files are on disk before a step goes on.
//!
//! Everything here works on files and directories. Nothing here knows of an adapter.

pub mod procedure;
pub mod sha256;

use std::io::{self, Write};
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// How a file that holds data of a vehicle is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    /// For appending, made if it is not there: the session log.
    Append,
    /// Made, and refused if a file of that name is there: a capture, a record.
    New,
}

/// Opens the file `name` in `directory` for writing, making the directory if it is not
/// there. Refuses a directory inside a git work tree unless git ignores what is put
/// there, and a file that is not a regular file of this user.
///
/// Whether git ignores the place is asked for `name`, and for an [`Opening::New`] file
/// for [`PROBE`] as well: a capture's own name is one git ignores wherever it lies, so
/// it says nothing about the directory.
pub fn open(directory: &Path, name: &str, opening: Opening) -> Result<std::fs::File, String> {
    let directory = std::path::absolute(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let path = directory.join(name);
    ignored_by_git(&path)?;
    if opening == Opening::New {
        ignored_by_git(&directory.join(PROBE))?;
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        // The log can hold identifiers in full, with --show-identifiers.
        builder.mode(0o700);
    }
    builder
        .create(&directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let refused = |why: String| format!("{}: {why}", path.display());
    let mut options = std::fs::OpenOptions::new();
    match opening {
        Opening::Append => options.append(true).create(true),
        Opening::New => options.write(true).create_new(true),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A link is not followed to wherever it leads, and a pipe with no reader is
        // an error here, where it would otherwise hold the command up for ever.
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(&path)
        .map_err(|error| refused(error.to_string()))?;
    // Asked of what was opened, not of the name, which may be something else by now.
    let metadata = file
        .metadata()
        .map_err(|error| refused(error.to_string()))?;
    if !metadata.is_file() {
        return Err(refused("not a regular file".into()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Only the owner of a file may change its mode, so this also refuses a file
        // that belongs to somebody else, and it closes a file that was left readable
        // by others.
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|error| {
                refused(format!(
                    "its mode cannot be set, so it is not a file of this user: {error}"
                ))
            })?;
    }
    Ok(file)
}

/// Makes the directory `name` in `parent`, readable by this user alone, and returns
/// after its name is on disk in `parent`. A directory that is there is taken as it is.
/// Refused where git would track what is put in it.
pub fn new_directory(parent: &Path, name: &str) -> io::Result<std::path::PathBuf> {
    let directory = parent.join(name);
    ignored_by_git(&directory.join(PROBE)).map_err(io::Error::other)?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&directory)?;
    sync_directory(parent)?;
    Ok(directory)
}

/// Makes the names in `directory` durable: a file that was made there is on disk
/// under its name only after this.
pub fn sync_directory(directory: &Path) -> io::Result<()> {
    std::fs::File::open(directory)?.sync_all()
}

/// Writes `bytes` to the new file `name` in `directory` and returns after the file
/// and its name are on disk. Refused if the file exists, and where git would track
/// it.
pub fn write_new(directory: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut file = open(directory, name, Opening::New).map_err(io::Error::other)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    sync_directory(directory)
}

/// Writes `bytes` at the end of `file`, which was opened by [`open`], and returns
/// after they are on disk.
pub fn append_durably(file: &mut std::fs::File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

/// The file `name` in `directory`, made if it is not there, locked for this process
/// alone for as long as what is returned is held. Waits while another process holds
/// the lock.
pub fn locked(directory: &Path, name: &str) -> io::Result<std::fs::File> {
    let lock = open(directory, name, Opening::Append).map_err(io::Error::other)?;
    lock_exclusive(&lock)
        .map_err(|why| io::Error::other(format!("{}: {why}", directory.join(name).display())))?;
    Ok(lock)
}

/// Whether another open file holds the lock of the file at `path` now. A file that is
/// not there holds none. A link is not followed. Nothing is made and nothing waits.
pub fn locked_elsewhere(path: &Path) -> io::Result<bool> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    try_lock_exclusive(&file).map(|taken| !taken)
}

#[cfg(unix)]
fn try_lock_exclusive(file: &std::fs::File) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    match nix::fcntl::flock(
        file.as_raw_fd(),
        nix::fcntl::FlockArg::LockExclusiveNonblock,
    ) {
        Ok(()) => Ok(true),
        Err(nix::errno::Errno::EWOULDBLOCK) => Ok(false),
        Err(error) => Err(io::Error::other(error.to_string())),
    }
}

#[cfg(not(unix))]
fn try_lock_exclusive(_: &std::fs::File) -> io::Result<bool> {
    Err(io::Error::other(
        "a file cannot be locked on this operating system",
    ))
}

#[cfg(unix)]
fn lock_exclusive(file: &std::fs::File) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    nix::fcntl::flock(file.as_raw_fd(), nix::fcntl::FlockArg::LockExclusive)
        .map_err(|error| error.to_string())
}

#[cfg(not(unix))]
fn lock_exclusive(_: &std::fs::File) -> Result<(), String> {
    Err("a file cannot be locked on this operating system".into())
}

/// A file name that no ignore rule is written for. Asking git about it in a directory
/// says whether the directory itself is ignored.
pub const PROBE: &str = "obdkit-file";

/// What git said when asked whether a directory is inside a work tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkTree {
    Inside,
    Outside,
    /// git failed in a way that does not say: a repository it does not trust or cannot
    /// read, for example.
    Unknown,
}

/// Reads the answer of `git rev-parse --is-inside-work-tree`. Only git saying that
/// there is no repository counts as outside one. Every other failure says nothing.
fn work_tree(succeeded: bool, stdout: &str, stderr: &str) -> WorkTree {
    match (succeeded, stdout.trim()) {
        (true, "true") => WorkTree::Inside,
        // Inside the `.git` directory of a repository: nothing there is tracked.
        (true, "false") => WorkTree::Outside,
        (false, _)
            if stderr
                .trim_start()
                .starts_with("fatal: not a git repository") =>
        {
            WorkTree::Outside
        }
        _ => WorkTree::Unknown,
    }
}

/// Refuses `file`, which need not exist, if it is inside a git work tree and git does
/// not ignore it there. A place outside any work tree is accepted. Fails if git cannot
/// say.
pub fn ignored_by_git(file: &Path) -> Result<(), String> {
    // git is run from the nearest directory that exists.
    let mut existing = file.parent();
    while let Some(directory) = existing {
        if directory.is_dir() {
            break;
        }
        existing = directory.parent();
    }
    let directory = existing.unwrap_or(Path::new("/"));
    let git = |args: &[&std::ffi::OsStr]| {
        let mut command = Command::new("git");
        // The repository is found from the directory, not from what the environment
        // names, and git's words are read in the language they are compared in.
        for variable in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_NAMESPACE",
            "GIT_CEILING_DIRECTORIES",
            "GIT_DISCOVERY_ACROSS_FILESYSTEM",
        ] {
            command.env_remove(variable);
        }
        command
            .env("LC_ALL", "C")
            .arg("-C")
            .arg(directory)
            .args(args)
            .output()
            .map_err(|error| {
                format!(
                    "cannot run git to check that {} is ignored: {error}",
                    file.display()
                )
            })
    };
    let cannot_say = |stderr: &[u8]| {
        format!(
            "git could not say whether {} is ignored: {}",
            file.display(),
            String::from_utf8_lossy(stderr).trim()
        )
    };
    let inside = git(&["rev-parse".as_ref(), "--is-inside-work-tree".as_ref()])?;
    match work_tree(
        inside.status.success(),
        &String::from_utf8_lossy(&inside.stdout),
        &String::from_utf8_lossy(&inside.stderr),
    ) {
        WorkTree::Outside => return Ok(()),
        WorkTree::Unknown => return Err(cannot_say(&inside.stderr)),
        WorkTree::Inside => {}
    }
    let ignored = git(&[
        "check-ignore".as_ref(),
        "-q".as_ref(),
        "--".as_ref(),
        file.as_os_str(),
    ])?;
    match ignored.status.code() {
        Some(0) => Ok(()),
        Some(1) => Err(format!(
            "{} is inside a git work tree and git does not ignore it. It belongs under \
             local/",
            file.display()
        )),
        _ => Err(cannot_say(&ignored.stderr)),
    }
}

/// The `local/` directory of the main checkout of the repository that `checkout`
/// belongs to. For a worktree that is the checkout whose git directory it shares (git's
/// common directory), so that every worktree of a clone keeps one `local/`. Fails if git
/// cannot say, or the repository has no checkout of its own.
pub fn main_local(checkout: &Path) -> Result<std::path::PathBuf, String> {
    let mut command = Command::new("git");
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_NAMESPACE",
        "GIT_CEILING_DIRECTORIES",
        "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    ] {
        command.env_remove(variable);
    }
    let output = command
        .env("LC_ALL", "C")
        .arg("-C")
        .arg(checkout)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .map_err(|error| format!("cannot run git to find the main checkout: {error}"))?;
    let common = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let found = std::path::PathBuf::from(&common);
    match (output.status.success(), found.file_name(), found.parent()) {
        (true, Some(name), Some(main)) if name == ".git" => Ok(main.join("local")),
        _ => Err(format!(
            "git does not name the main checkout of {}: {}",
            checkout.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )),
    }
}

/// The date of `time` in UTC, as `YYYY-MM-DD`.
pub fn date(time: SystemTime) -> String {
    timestamp(time)[..10].to_owned()
}

/// `time` in UTC, as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn timestamp(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since.as_secs();
    let (year, month, day) = civil(seconds / 86_400);
    let of_day = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60,
        since.subsec_millis()
    )
}

/// The year, month and day of the proleptic Gregorian calendar, `days` after 1 January
/// 1970. The year is counted from March inside, so that a leap day is the last day of
/// its year.
fn civil(days: u64) -> (u64, u64, u64) {
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_time_is_written_in_utc_with_milliseconds() {
        let at = |seconds: u64, millis: u64| {
            timestamp(UNIX_EPOCH + Duration::from_secs(seconds) + Duration::from_millis(millis))
        };
        assert_eq!(at(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(951_782_399, 999), "2000-02-28T23:59:59.999Z");
        assert_eq!(at(951_782_400, 0), "2000-02-29T00:00:00.000Z");
        assert_eq!(at(951_868_800, 7), "2000-03-01T00:00:00.007Z");
        assert_eq!(at(1_709_164_800, 0), "2024-02-29T00:00:00.000Z");
        assert_eq!(at(1_796_598_896, 120), "2026-12-06T23:14:56.120Z");
        assert_eq!(at(4_102_444_799, 0), "2099-12-31T23:59:59.000Z");
        assert_eq!(at(4_107_542_400, 0), "2100-03-01T00:00:00.000Z");
        assert_eq!(
            date(UNIX_EPOCH + Duration::from_secs(1_796_598_896)),
            "2026-12-06"
        );
    }

    #[test]
    fn only_git_saying_there_is_no_repository_counts_as_outside_one() {
        assert_eq!(work_tree(true, "true\n", ""), WorkTree::Inside);
        assert_eq!(work_tree(true, "false\n", ""), WorkTree::Outside);
        assert_eq!(
            work_tree(
                false,
                "",
                "fatal: not a git repository (or any of the parent directories): .git\n"
            ),
            WorkTree::Outside
        );
        for stderr in [
            "fatal: detected dubious ownership in repository at '/x'\n",
            "fatal: invalid gitfile format: /x/.git\n",
            "fatal: unable to access '/x/.git/config': Permission denied\n",
            "error: something\nfatal: not a git repository\n",
            "",
        ] {
            assert_eq!(work_tree(false, "", stderr), WorkTree::Unknown, "{stderr}");
        }
        assert_eq!(work_tree(true, "", ""), WorkTree::Unknown);
    }

    /// A directory of its own under the system's temporary directory, outside any
    /// work tree.
    fn scratch(name: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "obdkit-local-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn a_new_file_is_written_once_and_a_second_with_its_name_is_refused() {
        let directory = scratch("new");
        write_new(&directory, "a", b"one").unwrap();
        assert_eq!(std::fs::read(directory.join("a")).unwrap(), b"one");
        assert!(write_new(&directory, "a", b"two").is_err());
        assert_eq!(std::fs::read(directory.join("a")).unwrap(), b"one");
        // A directory that is not there is made.
        write_new(&directory.join("b"), "c", b"three").unwrap();
        assert_eq!(std::fs::read(directory.join("b/c")).unwrap(), b"three");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn appending_adds_to_the_end_and_a_link_is_not_followed() {
        let directory = scratch("append");
        let mut file = open(&directory, "log", Opening::Append).unwrap();
        append_durably(&mut file, b"one\n").unwrap();
        append_durably(&mut file, b"two\n").unwrap();
        assert_eq!(std::fs::read(directory.join("log")).unwrap(), b"one\ntwo\n");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(directory.join("log"), directory.join("link")).unwrap();
            assert!(open(&directory, "link", Opening::Append).is_err());
        }
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_place_git_tracks_is_refused() {
        // This crate's own sources are tracked.
        let tracked = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        assert!(ignored_by_git(&tracked.join("obdkit-file")).is_err());
        assert!(write_new(&tracked, "obdkit-file", b"x").is_err());
        assert!(!tracked.join("obdkit-file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_is_this_user_s_alone_and_so_is_a_directory_that_is_made() {
        use std::os::unix::fs::PermissionsExt;
        let directory = scratch("modes");
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        write_new(&directory.join("made"), "file", b"x").unwrap();
        assert_eq!(mode(&directory.join("made")), 0o700);
        assert_eq!(mode(&directory.join("made/file")), 0o600);
        // A file that was left readable by others is closed when it is opened.
        std::fs::write(directory.join("open"), b"").unwrap();
        std::fs::set_permissions(
            directory.join("open"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        open(&directory, "open", Opening::Append).unwrap();
        assert_eq!(mode(&directory.join("open")), 0o600);
        let made = new_directory(&directory, "vehicle").unwrap();
        assert_eq!(made, directory.join("vehicle"));
        assert_eq!(mode(&made), 0o700);
        // One that is there is taken as it is.
        assert_eq!(new_directory(&directory, "vehicle").unwrap(), made);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_new_file_whose_own_name_git_ignores_is_refused_in_a_place_git_tracks() {
        // `*.raw.rec` is ignored wherever it lies, so asking about the name alone would
        // let it be made among the tracked sources: the probe asks about the place.
        let tracked = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        assert!(ignored_by_git(&tracked.join("x.raw.rec")).is_ok());
        let refused = open(&tracked, "x.raw.rec", Opening::New).unwrap_err();
        assert!(refused.contains("obdkit-file"), "{refused}");
        assert!(!tracked.join("x.raw.rec").exists());
        assert!(new_directory(&tracked, "made").is_err());
        assert!(!tracked.join("made").exists());
    }

    #[cfg(unix)]
    #[test]
    fn what_is_not_a_regular_file_is_refused() {
        let directory = scratch("irregular");
        // A directory under the name.
        std::fs::create_dir(directory.join("directory")).unwrap();
        assert!(open(&directory, "directory", Opening::Append).is_err());
        assert!(write_new(&directory, "directory", b"x").is_err());
        // A pipe with no reader: refused at once, not waited on.
        nix::unistd::mkfifo(
            &directory.join("pipe"),
            nix::sys::stat::Mode::from_bits_truncate(0o600),
        )
        .unwrap();
        let started = std::time::Instant::now();
        assert!(open(&directory, "pipe", Opening::Append).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn every_worktree_of_a_clone_has_the_local_directory_of_its_main_checkout() {
        let directory = scratch("main-local").canonicalize().unwrap();
        let git = |at: &Path, args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(at)
                .args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(status.status.success(), "git {args:?}");
        };
        let main = directory.join("main");
        std::fs::create_dir_all(&main).unwrap();
        git(&main, &["init", "-q"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "x"]);
        git(&main, &["worktree", "add", "-q", "../tree", "-b", "tree"]);
        assert_eq!(main_local(&main).unwrap(), main.join("local"));
        assert_eq!(
            main_local(&directory.join("tree")).unwrap(),
            main.join("local")
        );
        // Outside any repository git cannot say.
        assert!(main_local(&std::env::temp_dir()).is_err());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_lock_is_held_while_its_file_is() {
        let directory = scratch("lock");
        let held = locked(&directory, "index.lock").unwrap();
        let other = std::fs::File::open(directory.join("index.lock")).unwrap();
        use std::os::fd::AsRawFd;
        let try_lock = |file: &std::fs::File| {
            nix::fcntl::flock(
                file.as_raw_fd(),
                nix::fcntl::FlockArg::LockExclusiveNonblock,
            )
        };
        assert!(try_lock(&other).is_err());
        drop(held);
        // A process that another test starts holds a copy of every open file from its
        // fork to its exec, the lock's among them, for a moment.
        let free = (0..200).any(|_| {
            try_lock(&other).is_ok() || {
                std::thread::sleep(Duration::from_millis(10));
                false
            }
        });
        assert!(free);
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
