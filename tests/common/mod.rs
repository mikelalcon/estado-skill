#![allow(dead_code)]
use assert_cmd::Command;
use std::path::Path;
use std::process::Command as Std;

pub const T: &str = "2026-12-10T15:12:03+00:00";

/// `estado` in `dir` with a temp HOME, UTC and a fixed clock.
pub fn estado(dir: &Path, home: &Path) -> Command {
    let mut c = estado_real_time(dir, home);
    c.env("ESTADO_NOW", "2026-12-10T15:12:03Z");
    c
}

pub fn estado_real_time(dir: &Path, home: &Path) -> Command {
    let mut c = Command::cargo_bin("estado").unwrap();
    c.current_dir(dir)
        .env("HOME", home)
        .env("TZ", "UTC")
        .env_remove("ESTADO_NOW");
    c
}

/// Run estado, assert success, return trimmed stdout.
pub fn ok(dir: &Path, home: &Path, args: &[&str]) -> String {
    let o = estado(dir, home).args(args).assert().success();
    String::from_utf8(o.get_output().stdout.clone())
        .unwrap()
        .trim_end()
        .to_string()
}

pub fn log(root: &Path) -> Vec<String> {
    std::fs::read_to_string(root.join(".estado/log"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

pub fn have_git() -> bool {
    Std::new("git").arg("--version").output().is_ok()
}

pub fn is_root() -> bool {
    Std::new("id")
        .arg("-u")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
        .unwrap_or(false)
}

/// Run git with a config-independent identity.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let o = Std::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// (temp dir guard, canonical project root, canonical home) with `estado init` done.
pub fn project() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    let home = base.join("home");
    let root = base.join("proj");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    ok(&root, &home, &["init"]);
    (d, root, home)
}

/// Restores a path's permissions on drop, so a failed assertion cannot leave
/// an undeletable directory behind.
pub struct RestoreMode(pub std::path::PathBuf, pub u32);

impl Drop for RestoreMode {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(self.1));
    }
}
