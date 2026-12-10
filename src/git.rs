//! Local git helpers. Every function runs `git -C dir ...` and returns
//! `None`/`false` on any failure. No network.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn run_raw(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

fn run(dir: &Path, args: &[&str]) -> Option<String> {
    let out = run_raw(dir, args)?;
    Some(String::from_utf8_lossy(&out).trim().to_string())
}

pub fn is_repo(dir: &Path) -> bool {
    run(dir, &["rev-parse", "--is-inside-work-tree"]).as_deref() == Some("true")
}

pub fn head_short(dir: &Path) -> Option<String> {
    run(dir, &["rev-parse", "--short", "HEAD"]).filter(|s| !s.is_empty())
}

/// `REMOTE/BRANCH` the current branch tracks.
pub fn upstream(dir: &Path) -> Option<String> {
    run(
        dir,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .filter(|s| !s.is_empty())
}

/// One whitespace-free token `{short head|nohead}-{16 hex}`. The hex is a
/// stable FNV-1a hash of the raw `status --porcelain=v1 -z --untracked-files=all`
/// output plus, for every path it lists, the file's size and mtime (nanoseconds)
/// or "missing". Repeat edits change mtime/size, so they change the token;
/// cost scales with the number of changed files only.
pub fn turn_fingerprint(dir: &Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    if !is_repo(dir) {
        return None;
    }
    let status = run_raw(
        dir,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    let top = PathBuf::from(run(dir, &["rev-parse", "--show-toplevel"])?);
    let mut buf = status.clone();
    let mut entries = status.split(|b| *b == 0).filter(|e| e.len() > 3);
    while let Some(e) = entries.next() {
        let (xy, path) = (&e[..2], &e[3..]);
        if xy.contains(&b'R') || xy.contains(&b'C') {
            entries.next(); // origin path of a rename/copy
        }
        let full = top.join(std::ffi::OsStr::from_bytes(path));
        buf.push(0);
        buf.extend_from_slice(path);
        match std::fs::metadata(&full) {
            Ok(m) => {
                let nanos = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                buf.extend_from_slice(format!(" {} {nanos}", m.len()).as_bytes());
            }
            Err(_) => buf.extend_from_slice(b" missing"),
        }
    }
    let mut h: u64 = 0xcbf29ce484222325;
    for b in &buf {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    let head = head_short(dir).unwrap_or_else(|| "nohead".into());
    Some(format!("{head}-{h:016x}"))
}

/// Does any remote-tracking branch contain the commit?
pub fn remote_contains(dir: &Path, sha: &str) -> bool {
    run(dir, &["branch", "-r", "--contains", sha]).is_some_and(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn g(dir: &Path, args: &[&str]) -> bool {
        Command::new("git")
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn have_git() -> bool {
        Command::new("git").arg("--version").output().is_ok()
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        assert!(g(d.path(), &["init", "-q"]));
        fs::write(d.path().join("a"), "1\n").unwrap();
        assert!(g(d.path(), &["add", "a"]));
        assert!(g(d.path(), &["commit", "-q", "-m", "i"]));
        d
    }

    #[test]
    fn fingerprint_changes_on_repeat_edit() {
        if !have_git() {
            return;
        }
        let d = repo();
        fs::write(d.path().join("a"), "2\n").unwrap();
        set_mtime(&d.path().join("a"), 1_000_000_000);
        let f1 = turn_fingerprint(d.path()).unwrap();
        fs::write(d.path().join("a"), "3\n").unwrap();
        set_mtime(&d.path().join("a"), 1_000_000_001);
        let f2 = turn_fingerprint(d.path()).unwrap();
        assert_ne!(f1, f2);
        for f in [&f1, &f2] {
            assert!(!f.chars().any(char::is_whitespace), "{f:?}");
        }
    }

    #[test]
    fn fingerprint_stable_without_changes() {
        if !have_git() {
            return;
        }
        let d = repo();
        fs::write(d.path().join("a"), "2\n").unwrap();
        assert_eq!(turn_fingerprint(d.path()), turn_fingerprint(d.path()));
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(turn_fingerprint(plain.path()), None);
    }

    #[test]
    fn remote_contains_detects_pushed_commit() {
        if !have_git() {
            return;
        }
        let d = repo();
        let bare = tempfile::tempdir().unwrap();
        assert!(g(bare.path(), &["init", "-q", "--bare"]));
        let url = bare.path().to_str().unwrap();
        assert!(g(d.path(), &["remote", "add", "origin", url]));
        let sha = head_short(d.path()).unwrap();
        assert!(!remote_contains(d.path(), &sha));
        assert!(g(d.path(), &["push", "-q", "-u", "origin", "main"]));
        assert!(remote_contains(d.path(), &sha));
    }

    #[test]
    fn upstream_reports_tracking_branch() {
        if !have_git() {
            return;
        }
        let d = repo();
        assert_eq!(upstream(d.path()), None);
        let bare = tempfile::tempdir().unwrap();
        assert!(g(bare.path(), &["init", "-q", "--bare"]));
        let url = bare.path().to_str().unwrap();
        assert!(g(d.path(), &["remote", "add", "origin", url]));
        assert!(g(d.path(), &["push", "-q", "-u", "origin", "main"]));
        assert_eq!(upstream(d.path()).as_deref(), Some("origin/main"));
    }

    fn set_mtime(p: &Path, secs: u64) {
        let f = fs::OpenOptions::new().write(true).open(p).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .unwrap();
    }

    #[test]
    fn fingerprint_unborn_repo_repeat_edit() {
        if !have_git() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        assert!(g(d.path(), &["init", "-q"]));
        let a = d.path().join("a");
        fs::write(&a, "1").unwrap();
        assert!(g(d.path(), &["add", "a"]));
        fs::write(&a, "22").unwrap();
        let f1 = turn_fingerprint(d.path()).unwrap();
        assert!(f1.starts_with("nohead-"));
        fs::write(&a, "33").unwrap(); // same size: only mtime differs
        set_mtime(&a, 1_000_000_000);
        let f2 = turn_fingerprint(d.path()).unwrap();
        assert_ne!(f1, f2);
    }

    #[test]
    fn fingerprint_untracked_repeat_edit() {
        if !have_git() {
            return;
        }
        let d = repo();
        let n = d.path().join("n");
        fs::write(&n, "x").unwrap();
        let f1 = turn_fingerprint(d.path()).unwrap();
        fs::write(&n, "y").unwrap(); // same size
        set_mtime(&n, 1_000_000_000);
        let f2 = turn_fingerprint(d.path()).unwrap();
        assert_ne!(f1, f2);
    }
}
