"""The pre-commit hook and tools/find-raw-recordings.sh, run in scratch repositories.

gitleaks is replaced by a stand-in that passes everything, so these tests cover what the
hook checks before it hands over to gitleaks.
"""

import os
import pathlib
import shutil
import subprocess

import pytest

ROOT = pathlib.Path(__file__).resolve().parent.parent
RAW = "obdkit-stn recording 1 raw"
CAPTURE = "obdkit capture 1 raw"


def git(repo, *args):
    return subprocess.run(
        ["git", "-C", str(repo), *args], check=True, capture_output=True, text=True
    )


@pytest.fixture
def repo(tmp_path):
    """A repository with the hook and the raw-recording check, and one commit."""
    repo = tmp_path / "repo"
    (repo / ".githooks").mkdir(parents=True)
    (repo / "tools").mkdir()
    shutil.copy(ROOT / ".githooks" / "pre-commit", repo / ".githooks" / "pre-commit")
    shutil.copy(ROOT / "tools" / "find-raw-recordings.sh", repo / "tools")
    git(repo, "init", "-q")
    git(repo, "config", "user.name", "Test")
    git(repo, "config", "user.email", "test@example.invalid")
    git(repo, "config", "commit.gpgsign", "false")
    (repo / ".gitignore").write_text("/local/\n")
    git(repo, "add", ".")
    git(repo, "commit", "-q", "-m", "start", "--no-verify")
    return repo


@pytest.fixture
def env(tmp_path):
    """The environment, with a gitleaks that passes everything first on the path."""
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    gitleaks = bin_dir / "gitleaks"
    gitleaks.write_text("#!/bin/sh\nexit 0\n")
    gitleaks.chmod(0o755)
    return {**os.environ, "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}"}


def hook(where, env):
    return subprocess.run(
        ["sh", ".githooks/pre-commit"], cwd=where, env=env, capture_output=True, text=True
    )


def stage(repo, name, content):
    path = repo / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content.encode() if isinstance(content, str) else content)
    git(repo, "add", "-f", name)


def test_an_ordinary_file_passes(repo, env):
    stage(repo, "notes.txt", "nothing to see\n")
    result = hook(repo, env)
    assert result.returncode == 0, result.stderr


@pytest.mark.parametrize(
    "content",
    [
        f"{RAW}\n0.000000 tx \" \"\n",
        f"{RAW}\r\n0.000000 tx \" \"\r\n",
        f"{RAW}\r\n",
        f"  {RAW}  \n",
        f"{RAW}",
        f"obdkit-stn recording 12 raw\n",
    ],
    ids=["lf", "crlf", "crlf-only", "spaces", "no-line-end", "two-digit-version"],
)
def test_a_raw_recording_is_refused(repo, env, content):
    stage(repo, "crates/x/tests/fixtures/info.rec", content)
    result = hook(repo, env)
    assert result.returncode == 1
    assert "crates/x/tests/fixtures/info.rec" in result.stderr


@pytest.mark.parametrize(
    "content",
    [
        f"{CAPTURE}\nframe 0 01200021 2 AABB\nended time-limit\n",
        f"{CAPTURE}\r\n",
        f"  {CAPTURE}  \n",
        f"{CAPTURE}",
        "obdkit capture 12 raw\n",
    ],
    ids=["lf", "crlf-only", "spaces", "no-line-end", "two-digit-version"],
)
def test_a_capture_of_a_listen_is_refused(repo, env, content):
    stage(repo, "docs/listen-example.raw.rec", content)
    result = hook(repo, env)
    assert result.returncode == 1
    assert "docs/listen-example.raw.rec" in result.stderr


@pytest.mark.parametrize(
    "content",
    [
        'pub const CAPTURE_HEADER: &str = "obdkit capture 1 raw";\n',
        "The first line of a capture is `obdkit capture 1 raw`.\n",
        "obdkit capture 1 rawness\n",
        "obdkit capture raw\n",
    ],
)
def test_a_mention_of_a_capture_passes(repo, env, content):
    stage(repo, "file.txt", content)
    result = hook(repo, env)
    assert result.returncode == 0, result.stderr


@pytest.mark.parametrize(
    "content",
    [
        "obdkit-stn recording 1 scrubbed\n",
        "//! obdkit-stn recording 1 raw\n",
        '"obdkit-stn recording 1 raw\\n"\n',
        "obdkit-stn recording 1 rawness\n",
    ],
)
def test_a_scrubbed_recording_or_a_mention_passes(repo, env, content):
    stage(repo, "file.txt", content)
    result = hook(repo, env)
    assert result.returncode == 0, result.stderr


def test_anything_under_local_is_refused(repo, env):
    stage(repo, "local/vehicles.yaml", "nothing\n")
    result = hook(repo, env)
    assert result.returncode == 1
    assert "local/ must never be committed" in result.stderr


def write_list(repo, text):
    (repo / "local").mkdir(exist_ok=True)
    (repo / "local" / "never-publish.txt").write_bytes(text.encode())


def test_an_entry_of_the_never_publish_list_is_refused(repo, env):
    write_list(repo, "# serial numbers\r\n\r\nQZ7SECRET42\r\n  \nOTHER-9\n")
    stage(repo, "docs/a.md", "the adapter says QZ7SECRET42 when asked\n")
    result = hook(repo, env)
    assert result.returncode == 1
    assert "docs/a.md" in result.stderr
    assert "QZ7SECRET42" not in result.stderr + result.stdout
    # Anywhere in the index, not only in what changed.
    git(repo, "commit", "-q", "-m", "x", "--no-verify")
    stage(repo, "other.txt", "fine\n")
    assert hook(repo, env).returncode == 1


def test_the_list_matches_literally_and_skips_blank_lines_and_comments(repo, env):
    write_list(repo, "\n# comment\n   \nA.B*C\n")
    stage(repo, "a.txt", "AxBBBC and # comment\n")
    result = hook(repo, env)
    assert result.returncode == 0, result.stderr
    stage(repo, "b.txt", "A.B*C\n")
    assert hook(repo, env).returncode == 1


def test_no_list_and_an_empty_list_pass(repo, env):
    stage(repo, "a.txt", "anything\n")
    assert hook(repo, env).returncode == 0
    write_list(repo, "\n\n# nothing yet\n")
    assert hook(repo, env).returncode == 0


def test_a_linked_worktree_uses_the_list_of_the_main_checkout(repo, env, tmp_path):
    write_list(repo, "QZ7SECRET42\n")
    worktree = tmp_path / "worktree"
    git(repo, "worktree", "add", "-q", str(worktree), "-b", "side")
    stage(worktree, "a.txt", "QZ7SECRET42\n")
    result = hook(worktree, env)
    assert result.returncode == 1
    assert "never-publish" in result.stderr


def test_the_check_over_the_whole_tracked_tree(repo, env):
    check = ["sh", "tools/find-raw-recordings.sh"]
    assert subprocess.run(check, cwd=repo, env=env).returncode == 0
    stage(repo, "a.rec", f"{RAW}\r\n")
    git(repo, "commit", "-q", "-m", "x", "--no-verify")
    result = subprocess.run(check, cwd=repo, env=env, capture_output=True, text=True)
    assert result.returncode == 1
    assert "a.rec" in result.stderr
    assert subprocess.run([*check, "--bad"], cwd=repo, env=env).returncode == 2


def test_the_check_over_the_whole_tracked_tree_finds_a_capture(repo, env):
    check = ["sh", "tools/find-raw-recordings.sh"]
    stage(repo, "captures/listen.raw.rec", f"{CAPTURE}\nended time-limit\n")
    git(repo, "commit", "-q", "-m", "x", "--no-verify")
    result = subprocess.run(check, cwd=repo, env=env, capture_output=True, text=True)
    assert result.returncode == 1
    assert "captures/listen.raw.rec" in result.stderr
