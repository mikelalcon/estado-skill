mod common;
use common::*;
use estado::format::{LogLine, parse_all};
use std::fs;

#[test]
fn full_lifecycle_writes_spec_events() {
    let (_d, root, home) = project();
    let r = |a: &[&str]| ok(&root, &home, a);
    assert_eq!(r(&["add", "World saving"]), "1");
    assert_eq!(r(&["add", "1", "Chunk file format"]), "1.1");
    assert_eq!(r(&["start", "1.1"]), "1.1 IN_PROGRESS");
    r(&[
        "progress",
        "1.1",
        "40",
        "Format drafted",
        "cargo build slow",
    ]);
    assert_eq!(r(&["ask", "1.1", "zstd or lz4?"]), "Q1");
    assert_eq!(r(&["stall", "1.1", "Q1"]), "1.1 STALLED");
    assert_eq!(r(&["answer", "Q1", "zstd"]), "Q1 ANSWERED");
    assert_eq!(r(&["decide", "Q1", "1.1", "zstd: 2x faster load"]), "D1");
    assert_eq!(r(&["resume", "1.1"]), "1.1 IN_PROGRESS");
    assert_eq!(r(&["done", "1.1", "4 MB world saves in 80 ms"]), "1.1 DONE");
    assert_eq!(r(&["clean", "fresh"]), "plan 2 STARTED");
    let log = log(&root);
    assert_eq!(log[0], "# estado log v1");
    let t = T;
    assert_eq!(
        &log[1..],
        [
            format!("{t} NEW_TASK 1 \"World saving\""),
            format!("{t} NEW_SUBTASK 1.1 \"Chunk file format\""),
            format!("{t} SUBTASK_STARTED 1.1"),
            format!("{t} SUBTASK_PROGRESS 1.1 40% \"Format drafted\" \"cargo build slow\""),
            format!("{t} OPEN_QUESTION Q1 1.1 \"zstd or lz4?\""),
            format!("{t} SUBTASK_STALLED 1.1 Q1"),
            format!("{t} QUESTION_ANSWERED Q1 \"zstd\""),
            format!("{t} DECISION D1 Q1 1.1 \"zstd: 2x faster load\""),
            format!("{t} SUBTASK_RESUMED 1.1"),
            format!("{t} SUBTASK_DONE 1.1 \"4 MB world saves in 80 ms\""),
            format!("{t} CLEAN_TASKS \"fresh\""),
        ]
    );
}

#[test]
fn other_confirmations() {
    let (_d, root, home) = project();
    let r = |a: &[&str]| ok(&root, &home, a);
    r(&["add", "a"]);
    assert_eq!(r(&["rename", "1", "b"]), "1 RENAMED");
    assert_eq!(r(&["pr", "1", "41"]), "1 PR 41");
    assert_eq!(r(&["pushed", "1", "origin/main"]), "1 PUSHED origin/main");
    assert_eq!(r(&["committed", "1", "a1b2c3d"]), "1 COMMITTED a1b2c3d");
    assert_eq!(r(&["fail", "1", "boom"]), "1 FAILED");
    assert_eq!(r(&["start", "1"]), "1 IN_PROGRESS");
    assert_eq!(r(&["cancel", "1", "nah"]), "1 CANCELLED");
    assert_eq!(r(&["ask", "why?"]), "Q1");
    assert_eq!(r(&["retire", "Q1", "moot"]), "Q1 RETIRED");
    assert_eq!(r(&["decide", "go"]), "D1");
    assert_eq!(r(&["delete", "1"]), "1 DELETED");
}

#[test]
fn errors_exit_2_and_write_nothing() {
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    let home = base.join("home");
    let root = base.join("p");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&root).unwrap();
    estado(&root, &home)
        .args(["add", "x"])
        .assert()
        .code(2)
        .stderr(predicates::str::contains("run `estado init` first"));
    ok(&root, &home, &["init"]);
    let fails: &[&[&str]] = &[
        &["done", "7"],
        &["answer", "3", "x"],
        &["answer", "Q3", "x"],
        &["add", "9", "x"],
    ];
    for a in fails {
        estado(&root, &home).args(*a).assert().code(2);
    }
    for a in [["no-commit", "99"], ["no-commit", "Q1"]] {
        estado(&root, &home).args(a).assert().code(2);
    }
    ok(&root, &home, &["add", "t"]);
    ok(&root, &home, &["add", "1", "s"]);
    ok(&root, &home, &["ask", "q?"]);
    ok(&root, &home, &["answer", "Q1", "a"]);
    let before = log(&root);
    let fails: &[&[&str]] = &[
        &["progress", "1", "140", "x"],
        &["progress", "1", "140%", "x"],
        &["progress", "1", "abc", "x"],
        &["add", "1.1", "x"],
        &["stall", "1", "Q1"],
        &["stall", "1", "Q9"],
        &["answer", "Q1", "again"],
        &["retire", "Q1", "again"],
        &["done", "1.5"],
        &["ask", "9", "x"],
        &["decide", "Q9", "x"],
        &["start", "Q1"],
        &["delete", "7"],
    ];
    for a in fails {
        estado(&root, &home).args(*a).assert().code(2);
    }
    assert_eq!(log(&root), before);
    ok(&root, &home, &["delete", "1"]);
    estado(&root, &home).args(["done", "1.1"]).assert().code(2);
    estado(&root, &home)
        .args(["add", "1", "x"])
        .assert()
        .code(2);
}

#[test]
fn write_failure_exits_3() {
    use std::os::unix::fs::PermissionsExt;
    if is_root() {
        return;
    }
    let (_d, root, home) = project();
    let p = root.join(".estado/log");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o444)).unwrap();
    estado(&root, &home)
        .args(["add", "x"])
        .assert()
        .code(3)
        .stderr(predicates::str::contains(p.display().to_string()));
}

#[test]
fn odd_transition_warns_but_writes() {
    let (_d, root, home) = project();
    ok(&root, &home, &["add", "a"]);
    ok(&root, &home, &["done", "1"]);
    estado(&root, &home)
        .args(["progress", "1", "30", "again"])
        .assert()
        .success()
        .stderr(predicates::str::contains("warning"));
    assert!(
        log(&root)
            .last()
            .unwrap()
            .ends_with("TASK_PROGRESS 1 30% \"again\"")
    );
}

#[test]
fn hyphen_and_quote_text_args() {
    let (_d, root, home) = project();
    ok(&root, &home, &["add", "-5% regression \"fix\""]);
    assert!(
        log(&root)
            .last()
            .unwrap()
            .ends_with("\"-5% regression \\\"fix\\\"\"")
    );
    ok(&root, &home, &["done", "1", "-x"]);
    ok(&root, &home, &["add", "1", "-y"]);
}

#[test]
fn parallel_adds_get_unique_ids() {
    let (_d, root, home) = project();
    let handles: Vec<_> = (0..20)
        .map(|i| {
            let (root, home) = (root.clone(), home.clone());
            std::thread::spawn(move || {
                let o = estado_real_time(&root, &home)
                    .args(["add", &format!("t{i}")])
                    .assert()
                    .success();
                String::from_utf8(o.get_output().stdout.clone())
                    .unwrap()
                    .trim()
                    .parse::<u32>()
                    .unwrap()
            })
        })
        .collect();
    let mut ids: Vec<u32> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, (1..=20).collect::<Vec<_>>());
    let text = fs::read_to_string(root.join(".estado/log")).unwrap();
    let entries = parse_all(&text)
        .into_iter()
        .filter(|l| matches!(l, LogLine::Entry(_)))
        .count();
    assert_eq!(entries, 20);
    assert!(
        parse_all(&text)
            .iter()
            .all(|l| !matches!(l, LogLine::Malformed(_)))
    );
}

#[test]
fn committed_defaults_to_head() {
    if !have_git() {
        return;
    }
    let (_d, root, home) = project();
    git(&root, &["init", "-q"]);
    git(&root, &["commit", "-q", "--allow-empty", "-m", "i"]);
    let head = git(&root, &["rev-parse", "--short", "HEAD"]);
    ok(&root, &home, &["add", "x"]);
    ok(&root, &home, &["committed", "1"]);
    assert_eq!(
        log(&root).last().unwrap(),
        &format!("{T} TASK_COMMITTED 1 {head}")
    );
}

#[test]
fn committed_without_repo_or_sha_is_usage() {
    if !have_git() {
        return;
    }
    let (_d, root, home) = project();
    ok(&root, &home, &["add", "x"]);
    // Outside any repo (temp dirs are not in one), no SHA given.
    estado(&root, &home)
        .env("GIT_CEILING_DIRECTORIES", root.parent().unwrap())
        .args(["committed", "1"])
        .assert()
        .code(2)
        .stderr(predicates::str::contains("not in a git repository"));
}

#[test]
fn committed_from_worktree_uses_worktree_head() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    let home = base.join("home");
    let main = base.join("main");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "i"]);
    git(&main, &["worktree", "add", "-q", "../wt", "-b", "wt"]);
    let wt = base.join("wt");
    git(&wt, &["commit", "-q", "--allow-empty", "-m", "w"]);
    let wt_head = git(&wt, &["rev-parse", "--short", "HEAD"]);
    let main_head = git(&main, &["rev-parse", "--short", "HEAD"]);
    assert_ne!(wt_head, main_head);
    ok(&main, &home, &["init"]);
    ok(&wt, &home, &["add", "x"]);
    ok(&wt, &home, &["committed", "1"]);
    assert_eq!(
        log(&main).last().unwrap(),
        &format!("{T} TASK_COMMITTED 1 {wt_head}")
    );
}

#[test]
fn pushed_needs_upstream_or_target() {
    if !have_git() {
        return;
    }
    let (_d, root, home) = project();
    git(&root, &["init", "-q"]);
    git(&root, &["commit", "-q", "--allow-empty", "-m", "i"]);
    ok(&root, &home, &["add", "x"]);
    estado(&root, &home)
        .args(["pushed", "1"])
        .assert()
        .code(2)
        .stderr(predicates::str::contains("no upstream"));
    ok(&root, &home, &["pushed", "1", "origin/main"]);
    assert!(
        log(&root)
            .last()
            .unwrap()
            .ends_with("TASK_PUSHED 1 origin/main")
    );
}

#[test]
fn dash_c_points_at_project() {
    let (d, root, home) = project();
    let other = d.path().join("other");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::create_dir_all(&other).unwrap();
    ok(&other, &home, &["-C", root.to_str().unwrap(), "add", "x"]);
    ok(
        &other,
        &home,
        &["-C", root.join("sub").to_str().unwrap(), "add", "y"],
    );
    let l = log(&root);
    assert!(l[1].ends_with("NEW_TASK 1 \"x\""));
    assert!(l[2].ends_with("NEW_TASK 2 \"y\""));
}

#[test]
fn worktree_writes_to_main_log() {
    if !have_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    let home = base.join("home");
    let main = base.join("main");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "i"]);
    git(&main, &["worktree", "add", "-q", "../wt", "-b", "wt"]);
    let wt = base.join("wt");
    ok(&main, &home, &["init"]);
    ok(&wt, &home, &["add", "x"]);
    assert!(log(&main).last().unwrap().ends_with("NEW_TASK 1 \"x\""));
    assert!(!wt.join(".estado").exists());
}

#[test]
fn init_registers_project_and_tolerates_readonly_home() {
    use std::os::unix::fs::PermissionsExt;
    let (_d, root, home) = project();
    let reg = fs::read_to_string(home.join(".estado/projects")).unwrap();
    assert_eq!(reg.trim(), root.display().to_string());
    if is_root() {
        return;
    }
    let d2 = tempfile::tempdir().unwrap();
    let base = d2.path().canonicalize().unwrap();
    let home2 = base.join("h");
    let p2 = base.join("p");
    fs::create_dir_all(&home2).unwrap();
    fs::create_dir_all(&p2).unwrap();
    let _guard = RestoreMode(home2.clone(), 0o755);
    fs::set_permissions(&home2, fs::Permissions::from_mode(0o555)).unwrap();
    estado(&p2, &home2)
        .arg("init")
        .assert()
        .success()
        .stderr(predicates::str::contains("could not register"));
    assert!(p2.join(".estado/log").exists());
}

#[test]
fn init_refuses_home_and_install_needs_agent_exit_2() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().canonicalize().unwrap();
    estado(&home, &home)
        .arg("init")
        .assert()
        .code(2)
        .stderr(predicates::str::contains(
            "refusing to init in your home folder",
        ));
    assert!(!home.join(".estado/log").exists());
    estado(&home, &home)
        .arg("all")
        .assert()
        .code(2)
        .stderr(predicates::str::contains("needs a terminal"));
    estado(&home, &home)
        .arg("install")
        .assert()
        .code(2)
        .stderr(predicates::str::contains("no agents found"));
    // No verb, no terminal, no project: the same usage error as `status`.
    estado(&home, &home)
        .assert()
        .code(2)
        .stderr(predicates::str::contains("no estado project"));
}

#[test]
fn no_tty_prints_status() {
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    let home = base.join("home");
    let root = base.join("voxel");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    common::ok(&root, &home, &["init"]);
    let out = common::ok(&root, &home, &[]);
    assert!(out.starts_with("estado · "), "{out}");
}

#[test]
fn relative_project_flag_finds_the_root() {
    let (_d, root, home) = project();
    std::fs::create_dir_all(root.join("s")).unwrap();
    let parent = root.parent().unwrap();
    let out = ok(parent, &home, &["-C", "proj/s", "status"]);
    assert!(out.starts_with("estado · proj"), "{out}");
}

#[test]
fn closed_stdout_does_not_panic() {
    use std::process::Stdio;
    let (_d, root, home) = project();
    let mut c = std::process::Command::new(assert_cmd::cargo::cargo_bin("estado"));
    let mut child = c
        .current_dir(&root)
        .env("HOME", &home)
        .arg("status")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take()); // close the read end before it writes
    let o = child.wait_with_output().unwrap();
    assert_ne!(
        o.status.code(),
        Some(101),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!String::from_utf8_lossy(&o.stderr).contains("panicked"));
}

#[test]
fn recall_writes_once_and_is_validated() {
    let (_d, root, home) = project();
    let r = |a: &[&str]| ok(&root, &home, a);
    r(&["add", "t"]);
    r(&["ask", "zstd or lz4?"]);
    r(&["ask", "second?"]);
    r(&["answer", "Q2", "x"]);
    for bad in [["recall", "Q9"], ["recall", "Q2"], ["recall", "1"]] {
        estado(&root, &home).args(bad).assert().code(2);
    }
    let before = log(&root);
    assert_eq!(r(&["recall", "Q1"]), "Q1 RECALLED");
    let once = log(&root);
    assert_eq!(once.len(), before.len() + 1);
    assert!(once.last().unwrap().ends_with(" QUESTION_RECALLED Q1"));
    // already pending: nothing written, same answer, exit 0
    assert_eq!(r(&["recall", "Q1"]), "Q1 RECALLED");
    assert_eq!(log(&root), once);
    let status = r(&["status"]);
    assert!(
        status.contains("OPEN_QUESTION Q1 \"zstd or lz4?\" RECALLED"),
        "{status}"
    );
    for g in estado::tui::glyphs::GLYPHS {
        assert!(!status.contains(g), "icon {g} leaked");
    }
    // retired question cannot be recalled
    r(&["retire", "Q1", "moot"]);
    estado(&root, &home).args(["recall", "Q1"]).assert().code(2);
}

#[test]
fn check_rejects_delivery_without_pending_recall() {
    use estado::commands::check;
    use estado::event::Event;
    use estado::format::parse_all;
    use estado::replay::replay;
    let t = "2026-12-10T15:00:00+00:00";
    let base = format!("{t} OPEN_QUESTION Q1 \"q?\"\n");
    let q = "Q1".parse().unwrap();
    let b = replay(&parse_all(&base));
    assert!(check(&b, &Event::Delivered { q }).is_err());
    assert!(check(&b, &Event::Recalled { q }).is_ok());
    let b = replay(&parse_all(&format!("{base}{t} QUESTION_RECALLED Q1\n")));
    assert!(check(&b, &Event::Delivered { q }).is_ok());
    assert!(check(&b, &Event::Recalled { q }).is_ok());
    let b = replay(&parse_all(&format!(
        "{base}{t} QUESTION_RECALLED Q1\n{t} QUESTION_ANSWERED Q1 \"x\"\n"
    )));
    assert!(check(&b, &Event::Delivered { q }).is_err());
    assert!(check(&b, &Event::Recalled { q }).is_err());
}

// ---- estado wait ----

struct Waiter(std::process::Child);

impl Drop for Waiter {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_wait(root: &std::path::Path, home: &std::path::Path) -> Waiter {
    let c = estado(root, home);
    let prog = c.get_program().to_owned();
    let mut sc = std::process::Command::new(prog);
    sc.current_dir(root)
        .env("HOME", home)
        .env("TZ", "UTC")
        .env("ESTADO_NOW", "2026-12-10T15:12:03Z")
        .arg("wait")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    Waiter(sc.spawn().unwrap())
}

/// Wait up to `secs` for the child to exit; Some(stdout) if it did, None if still running.
fn finished(w: &mut Waiter, secs: u64) -> Option<String> {
    use std::io::Read;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    loop {
        if let Some(st) = w.0.try_wait().unwrap() {
            assert!(st.success());
            let mut s = String::new();
            w.0.stdout.take().unwrap().read_to_string(&mut s).unwrap();
            return Some(s);
        }
        if std::time::Instant::now() >= end {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn wait_project() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    let home = base.join("home");
    let root = base.join("p");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&root).unwrap();
    ok(&root, &home, &["init"]);
    ok(&root, &home, &["add", "Region index"]);
    ok(&root, &home, &["ask", "1", "zstd or lz4?"]);
    (d, root, home)
}

#[test]
fn wait_without_project_exits_2() {
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    let home = base.join("home");
    fs::create_dir_all(&home).unwrap();
    estado(&base, &home).arg("wait").assert().code(2);
}

#[test]
fn wait_prints_a_recalled_question_and_exits() {
    let (_d, root, home) = wait_project();
    let mut w = spawn_wait(&root, &home);
    assert!(finished(&mut w, 1).is_none(), "wait must block");
    assert_eq!(ok(&root, &home, &["recall", "Q1"]), "Q1 RECALLED");
    let out = finished(&mut w, 5).expect("wait should exit after the recall");
    assert_eq!(
        out.trim_end(),
        "The user clicked Q1 in the estado viewer. Ask it again now, in plain words, and wait for the answer: Q1: \"zstd or lz4?\" (task 1 \"Region index\")"
    );
    let delivered = log(&root)
        .iter()
        .filter(|l| l.contains("QUESTION_DELIVERED"))
        .count();
    assert_eq!(delivered, 1);
}

#[test]
fn two_waiters_one_recall_exactly_one_delivery() {
    let (_d, root, home) = wait_project();
    let mut a = spawn_wait(&root, &home);
    let mut b = spawn_wait(&root, &home);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    ok(&root, &home, &["recall", "Q1"]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    let (mut oa, mut ob) = (None, None);
    while std::time::Instant::now() < deadline && oa.is_none() && ob.is_none() {
        oa = finished(&mut a, 0);
        ob = finished(&mut b, 0);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // Give a wrongly-running second waiter time to also exit.
    std::thread::sleep(std::time::Duration::from_millis(2500));
    if oa.is_none() {
        oa = finished(&mut a, 0);
    }
    if ob.is_none() {
        ob = finished(&mut b, 0);
    }
    assert!(
        oa.is_some() ^ ob.is_some(),
        "exactly one waiter prints: {oa:?} {ob:?}"
    );
    let delivered = log(&root)
        .iter()
        .filter(|l| l.contains("QUESTION_DELIVERED"))
        .count();
    assert_eq!(delivered, 1);
}
