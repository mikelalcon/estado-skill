//! Local git helpers. Every function runs `git -C dir ...` and returns
//! `None`/`false` on any failure. No network.

use std::path::Path;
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
/// stable FNV-1a hash of the raw porcelain status plus the content diff
/// against HEAD (staged and unstaged), so repeat edits to a file change it.
pub fn turn_fingerprint(dir: &Path) -> Option<String> {
    if !is_repo(dir) {
        return None;
    }
    let status = run_raw(dir, &["status", "--porcelain=v1", "-z"])?;
    let diff = run_raw(dir, &["diff", "HEAD", "--binary"]).unwrap_or_default();
    let mut h: u64 = 0xcbf29ce484222325;
    for b in status.iter().chain([0u8].iter()).chain(diff.iter()) {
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
        let f1 = turn_fingerprint(d.path()).unwrap();
        fs::write(d.path().join("a"), "3\n").unwrap();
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
}
