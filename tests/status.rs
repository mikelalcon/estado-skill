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
        out.contains("LAST 14:55 SUBTASK_COMMITTED 9.1 a1b2c3d · 14:55 SUBTASK_DONE 9.1 \"4 MB world saves in 80 ms\" · 14:40 SUBTASK_RESUMED 9.2"),
        "{out}"
    );
    assert!(!out.contains("NEXT"), "{out}");
    for g in GLYPHS {
        assert!(!out.contains(g), "icon {g} leaked into status");
    }
    let full = ok(&root, &home, &["status", "--full"]);
    assert!(
        full.contains("DECISIONS") && full.contains("QUESTIONS"),
        "{full}"
    );
    for needle in [
        "9 \"World saving\" DEFINED",
        "9.1 \"Chunk file format\" DONE",
        "9.2 \"Region index\" IN_PROGRESS",
        "Q3 \"zstd or lz4?\" ANSWERED \"zstd\"",
        "D2 \"zstd: 2x faster load\"",
    ] {
        assert!(full.contains(needle), "{needle} missing in {full}");
    }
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
fn no_commit_task_is_not_listed_as_uncommitted() {
    if !have_git() {
        return;
    }
    let (_d, root, home) = project();
    git(&root, &["init"]);
    ok(&root, &home, &["add", "a"]);
    ok(&root, &home, &["add", "b"]);
    ok(&root, &home, &["done", "1"]);
    ok(&root, &home, &["done", "2"]);
    assert_eq!(
        ok(&root, &home, &["no-commit", "1", "research"]),
        "1 NO_COMMIT"
    );
    let out = ok(&root, &home, &["status"]);
    assert!(out.lines().any(|l| l == "NOT_COMMITTED 2"), "{out}");
}

#[test]
fn status_without_project_exits_2() {
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    estado(&base, &base).arg("status").assert().code(2);
}

#[test]
fn next_lists_leaves_in_id_order_max_three() {
    let mut log = String::from("# estado log v1\n");
    log += "2026-12-10T15:00:00+00:00 NEW_TASK 1 \"parent\"\n";
    log += "2026-12-10T15:00:00+00:00 NEW_SUBTASK 1.1 \"a\"\n";
    log += "2026-12-10T15:00:00+00:00 NEW_SUBTASK 1.2 \"b\"\n";
    log += "2026-12-10T15:00:00+00:00 NEW_TASK 2 \"solo\"\n";
    log += "2026-12-10T15:00:00+00:00 NEW_TASK 3 \"c\"\n";
    let (_d, root, home) = setup(&log);
    let out = ok(&root, &home, &["status"]);
    assert!(
        out.lines()
            .any(|l| l == "NEXT 1.1 \"a\" · 1.2 \"b\" · 2 \"solo\""),
        "{out}"
    );
}

#[test]
fn done_parent_with_committed_subtasks_is_not_flagged() {
    if !have_git() {
        return;
    }
    let (_d, root, home) = project();
    git(&root, &["init"]);
    let log = "# estado log v1\n\
2026-12-10T15:00:00+00:00 NEW_TASK 1 \"p\"\n\
2026-12-10T15:00:00+00:00 NEW_SUBTASK 1.1 \"s\"\n\
2026-12-10T15:00:00+00:00 NEW_SUBTASK 1.2 \"t\"\n\
2026-12-10T15:00:01+00:00 SUBTASK_DONE 1.1 \"ok\"\n\
2026-12-10T15:00:02+00:00 SUBTASK_COMMITTED 1.1 abc1234\n\
2026-12-10T15:00:03+00:00 SUBTASK_DONE 1.2 \"ok\"\n\
2026-12-10T15:00:04+00:00 TASK_DONE 1 \"ok\"\n";
    std::fs::write(root.join(".estado/log"), log).unwrap();
    let out = ok(&root, &home, &["status"]);
    assert!(out.lines().any(|l| l == "NOT_COMMITTED 1.2"), "{out}");
}

#[test]
fn group_of_nine_is_not_collapsed_but_ten_is() {
    for (n, collapsed) in [(9, false), (10, true)] {
        let mut log = String::from("# estado log v1\n");
        for i in 1..=n {
            log += &format!("2026-12-10T15:00:00+00:00 NEW_TASK {i} \"t{i}\"\n");
            log += &format!("2026-12-10T15:00:01+00:00 TASK_STARTED {i}\n");
        }
        // pad over 30 lines with questions
        for q in 1..=25 {
            log += &format!("2026-12-10T15:00:02+00:00 OPEN_QUESTION Q{q} \"q{q}?\"\n");
        }
        let (_d, root, home) = setup(&log);
        let out = ok(&root, &home, &["status"]);
        assert_eq!(out.contains("… "), collapsed, "n={n}\n{out}");
        if !collapsed {
            assert!(out.contains("IN_PROGRESS 9 \"t9\""), "{out}");
        } else {
            assert!(out.contains("… 2 more (estado status --full)"), "{out}");
        }
    }
}

#[test]
fn last_shows_date_for_other_days() {
    let log = "# estado log v1\n\
2026-12-08T09:05:00+00:00 NEW_TASK 1 \"a\"\n\
2026-12-10T10:00:00+00:00 TASK_STARTED 1\n";
    let (_d, root, home) = setup(log);
    let out = ok(&root, &home, &["status"]);
    assert!(
        out.contains("LAST 10:00 TASK_STARTED 1 · 12-08 09:05 NEW_TASK 1 \"a\""),
        "{out}"
    );
}

fn git_log_setup(log: &str) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let (d, root, home) = project();
    git(&root, &["init"]);
    std::fs::write(root.join(".estado/log"), log).unwrap();
    (d, root, home)
}

#[test]
fn cancelled_parent_subtasks_are_not_leaves() {
    if !have_git() {
        return;
    }
    let log = "# estado log v1\n\
2026-12-10T15:00:00+00:00 NEW_TASK 1 \"p\"\n\
2026-12-10T15:00:00+00:00 NEW_SUBTASK 1.1 \"done\"\n\
2026-12-10T15:00:00+00:00 NEW_SUBTASK 1.2 \"todo\"\n\
2026-12-10T15:00:01+00:00 SUBTASK_DONE 1.1 \"ok\"\n\
2026-12-10T15:00:02+00:00 TASK_CANCELLED 1 \"no\"\n";
    let (_d, root, home) = git_log_setup(log);
    let out = ok(&root, &home, &["status"]);
    assert!(!out.contains("NOT_COMMITTED"), "{out}");
    assert!(!out.contains("NEXT"), "{out}");
}

#[test]
fn done_parent_with_all_subtasks_cancelled_is_a_leaf() {
    if !have_git() {
        return;
    }
    let log = "# estado log v1\n\
2026-12-10T15:00:00+00:00 NEW_TASK 1 \"p\"\n\
2026-12-10T15:00:00+00:00 NEW_SUBTASK 1.1 \"x\"\n\
2026-12-10T15:00:01+00:00 SUBTASK_CANCELLED 1.1 \"no\"\n\
2026-12-10T15:00:02+00:00 TASK_DONE 1 \"ok\"\n";
    let (_d, root, home) = git_log_setup(log);
    let out = ok(&root, &home, &["status"]);
    assert!(out.lines().any(|l| l == "NOT_COMMITTED 1"), "{out}");
}

#[test]
fn status_shortens_long_text_but_never_questions() {
    let long = "x".repeat(300);
    let log = format!(
        "# estado log v1\n\
{T} NEW_TASK 1 \"{long}\"\n\
{T} TASK_STARTED 1\n\
{T} OPEN_QUESTION Q1 1 \"{long}\"\n\
{T} NEW_TASK 2 \"{long}\"\n"
    );
    let (_d, root, home) = setup(&log);
    let out = ok(&root, &home, &["status"]);
    for l in out.lines() {
        if l.starts_with("OPEN_QUESTION") {
            assert!(l.contains(&long), "question was shortened: {l}");
        } else if l.starts_with("IN_PROGRESS") || l.starts_with("NEXT") {
            assert!(l.chars().count() < 160, "{l}");
            assert!(l.contains('…'), "{l}");
        }
    }
    assert!(out.contains("IN_PROGRESS 1"), "{out}");
    let full = ok(&root, &home, &["status", "--full"]);
    assert!(full.contains(&format!("1 \"{long}\"")), "{full}");
}
