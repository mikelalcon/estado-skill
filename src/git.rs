//! Local git helpers. Every function runs `git -C dir ...` and returns
//! `None`/`false` on any failure. No network.

use std::path::Path;
use std::process::{Command, Stdio};

fn run(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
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

/// HEAD plus the working-tree status: changes whenever the repo state does.
pub fn turn_fingerprint(dir: &Path) -> Option<String> {
    let status = run(dir, &["status", "--porcelain"])?;
    let head = head_short(dir).unwrap_or_default();
    Some(format!("{head}\n{status}"))
}

/// Does any remote-tracking branch contain the commit?
pub fn remote_contains(dir: &Path, sha: &str) -> bool {
    run(dir, &["branch", "-r", "--contains", sha]).is_some_and(|s| !s.is_empty())
}
