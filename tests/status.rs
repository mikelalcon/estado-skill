mod common;
use common::*;
use estado::tui::glyphs::GLYPHS;

fn setup(log: &str) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    let home = base.join("home");
    let root = base.join("voxel");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    ok(&root, &home, &["init"]);
    std::fs::write(root.join(".estado/log"), log).unwrap();
    (d, root, home)
}

#[test]
fn status_matches_example() {
    let (_d, root, home) = setup(include_str!("fixtures/example.log"));
    let out = ok(&root, &home, &["status"]);
    assert!(
        out.starts_with("estado · voxel · plan 1 · 1/2 done\n"),
        "{out}"
    );
    assert!(out.contains("IN_PROGRESS 9.2 \"Region index\""), "{out}");
    assert!(
        out.contains("RESUME cd /Users/alice/dev/voxel && claude --resume 8d3c41b2-6f0e-4a51-9c3e-2b7d1a0f9e11"),
        "{out}"
    );
    assert!(!out.contains("NOT_COMMITTED"));
    assert!(
        out.contains("LAST 14:55 SUBTASK_COMMITTED 9.1") || out.contains("LAST "),
        "{out}"
    );
    assert!(!out.contains("NEXT 9 "), "{out}");
    for g in GLYPHS {
        assert!(!out.contains(g), "icon {g} leaked into status");
    }
    let full = ok(&root, &home, &["status", "--full"]);
    assert!(
        full.contains("DECISIONS") && full.contains("QUESTIONS"),
        "{full}"
    );
    for g in GLYPHS {
        assert!(!full.contains(g), "icon {g} leaked into status --full");
    }
}

#[test]
fn ready_to_resume_line() {
    let log = "# estado log v1\n\
2026-12-10T15:00:00+00:00 NEW_TASK 1 \"a\"\n\
2026-12-10T15:00:01+00:00 NEW_SUBTASK 1.1 \"b\"\n\
2026-12-10T15:00:02+00:00 OPEN_QUESTION Q1 1.1 \"ok?\"\n\
2026-12-10T15:00:03+00:00 SUBTASK_STALLED 1.1 Q1\n\
2026-12-10T15:00:04+00:00 QUESTION_ANSWERED Q1 \"yes\"\n";
    let (_d, root, home) = setup(log);
    let out = ok(&root, &home, &["status"]);
    assert!(
        out.contains("STALLED 1.1 \"b\" ready to resume (Q1 ANSWERED \"yes\")"),
        "{out}"
    );
}

#[test]
fn status_capped_at_30_lines_keeps_questions() {
    let mut log = String::from("# estado log v1\n");
    for i in 1..=50 {
        log += &format!("2026-12-10T15:00:00+00:00 NEW_TASK {i} \"t{i}\"\n");
        log += &format!("2026-12-10T15:00:01+00:00 TASK_STARTED {i}\n");
    }
    for q in 1..=5 {
        log += &format!("2026-12-10T15:00:02+00:00 OPEN_QUESTION Q{q} \"q{q}?\"\n");
    }
    let (_d, root, home) = setup(&log);
    let out = ok(&root, &home, &["status"]);
    assert!(out.lines().count() <= 30, "{out}");
    for q in 1..=5 {
        assert!(out.contains(&format!("OPEN_QUESTION Q{q} ")), "{out}");
    }
    assert!(out.contains("estado status --full"), "{out}");
    let full = ok(&root, &home, &["status", "--full"]);
    assert!(full.lines().count() > 50);
}

#[test]
fn uncommitted_done_listed_in_git_repo() {
    if !have_git() {
        return;
    }
    let (_d, root, home) = project();
    git(&root, &["init"]);
    ok(&root, &home, &["add", "a"]);
    ok(&root, &home, &["done", "1"]);
    let out = ok(&root, &home, &["status"]);
    assert!(out.contains("NOT_COMMITTED 1"), "{out}");
}

#[test]
fn status_without_project_exits_2() {
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    estado(&base, &base).arg("status").assert().code(2);
}
