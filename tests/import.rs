mod common;
use common::*;
use estado::store::Store;

const FILE: &str = "# estado log v1\n2026-12-01T09:00:00+00:00 NEW_TASK 1 \"Design\"\n2026-12-01T09:00:00+00:00 TASK_DONE 1 \"approved\"\n2026-12-02T10:00:00+00:00 NEW_TASK 2 \"Build\"\nTASK_STARTED 2\nOPEN_QUESTION Q1 2 \"zstd or lz4?\"\nDECISION D1 \"Rust, one binary\"\n";

fn run_import(
    root: &std::path::Path,
    home: &std::path::Path,
    text: &str,
) -> assert_cmd::assert::Assert {
    std::fs::write(root.join(".estado/backfill.txt"), text).unwrap();
    estado(root, home)
        .args(["import", ".estado/backfill.txt", "from the voxel session"])
        .assert()
}

#[test]
fn import_accepts_no_commit() {
    let (_d, root, home) = project();
    run_import(
        &root,
        &home,
        "# estado log v1\n2026-12-01T09:00:00+00:00 NEW_TASK 1 \"A\"\nTASK_NO_COMMIT 1 \"r\"\n",
    )
    .success();
    assert!(
        log(&root)
            .iter()
            .any(|l| l.ends_with("TASK_NO_COMMIT 1 \"r\""))
    );
}

#[test]
fn import_backfills_with_given_times() {
    let (_d, root, home) = project();
    let out = run_import(&root, &home, FILE).success();
    assert_eq!(
        String::from_utf8(out.get_output().stdout.clone()).unwrap(),
        "imported 6 events (tasks: 2, questions: 1, decisions: 1)\n"
    );
    let expected: Vec<String> = vec![
        format!("{T} BACKFILL_START \"from the voxel session\""),
        "2026-12-01T09:00:00+00:00 NEW_TASK 1 \"Design\"".into(),
        "2026-12-01T09:00:00+00:00 TASK_DONE 1 \"approved\"".into(),
        "2026-12-02T10:00:00+00:00 NEW_TASK 2 \"Build\"".into(),
        "2026-12-02T10:00:00+00:00 TASK_STARTED 2".into(),
        "2026-12-02T10:00:00+00:00 OPEN_QUESTION Q1 2 \"zstd or lz4?\"".into(),
        "2026-12-02T10:00:00+00:00 DECISION D1 \"Rust, one binary\"".into(),
        format!("{T} BACKFILL_END 6"),
    ];
    assert_eq!(log(&root)[1..], expected[..]);
    assert_eq!(ok(&root, &home, &["add", "next"]), "3");
    assert_eq!(ok(&root, &home, &["ask", "q"]), "Q2");
    let status = ok(&root, &home, &["status"]);
    assert!(status.contains("OPEN_QUESTION Q1"), "{status}");
    assert!(status.contains("IN_PROGRESS 2 \"Build\""), "{status}");
}

#[test]
fn import_rejects_bad_files_and_writes_nothing() {
    let (_d, root, home) = project();
    ok(&root, &home, &["add", "existing"]);
    let before = log(&root);
    let cases: &[(&str, &str)] = &[
        ("FOO 1", "line 1"),
        ("NEW_TASK 2 \"x", "line 1"),
        ("TASK_DONE 9", "line 1"),
        ("NEW_TASK 1 \"dup\"", "line 1"),
        ("SESSION claude s1", "line 1"),
        ("2099-01-01T00:00:00+00:00 NEW_TASK 2 \"x\"", "line 1"),
        (
            "2026-12-02T00:00:00+00:00 NEW_TASK 2 \"a\"\n2026-12-01T00:00:00+00:00 NEW_TASK 3 \"b\"",
            "line 2",
        ),
        ("BACKFILL_START \"x\"", "line 1"),
        ("# only comments\n", "no events"),
    ];
    for (text, want) in cases {
        let o = run_import(&root, &home, text).code(2);
        let err = String::from_utf8_lossy(&o.get_output().stderr).to_string();
        assert!(err.contains(want), "{text:?}: {err}");
        assert_eq!(log(&root), before, "{text:?}");
    }
    let o = run_import(&root, &home, "FOO 1\n# c\nTASK_DONE 9\n").code(2);
    let err = String::from_utf8_lossy(&o.get_output().stderr).to_string();
    assert!(err.contains("line 1") && err.contains("line 3"), "{err}");
    assert_eq!(log(&root), before);
}

#[test]
fn later_lines_see_earlier_ones_and_old_ids_are_rejected() {
    let (_d, root, home) = project();
    ok(&root, &home, &["add", "existing"]);
    ok(&root, &home, &["delete", "1"]);
    // 1 was used (and deleted): an import may not reuse it, but 2 is fine
    let o = run_import(&root, &home, "NEW_TASK 1 \"again\"\n").code(2);
    assert!(String::from_utf8_lossy(&o.get_output().stderr).contains("id already used"));
    let o = run_import(
        &root,
        &home,
        "NEW_TASK 2 \"a\"\nNEW_SUBTASK 2.1 \"b\"\nTASK_DONE 2\nSUBTASK_DONE 2.1\n",
    )
    .success();
    assert!(String::from_utf8_lossy(&o.get_output().stdout).starts_with("imported 4 events"));
}

#[test]
fn old_timestamps_warn() {
    let (_d, root, home) = project();
    ok(&root, &home, &["add", "existing"]);
    let o = run_import(&root, &home, "2026-01-01T00:00:00+00:00 NEW_TASK 2 \"a\"\n").success();
    let err = String::from_utf8_lossy(&o.get_output().stderr).to_string();
    assert!(
        err.contains("imported history predates the last log entry; appended after it"),
        "{err}"
    );
}

#[test]
fn missing_file_exits_2() {
    let (_d, root, home) = project();
    let o = estado(&root, &home)
        .args(["import", "nope.txt"])
        .assert()
        .code(2);
    assert!(String::from_utf8_lossy(&o.get_output().stderr).contains("nope.txt"));
}

#[test]
fn reconstructed_flag_in_timeline() {
    let (_d, root, home) = project();
    run_import(&root, &home, FILE).success();
    ok(&root, &home, &["add", "live"]);
    let board = Store::new(root.clone()).board().unwrap();
    let tl = &board.current().timeline;
    assert_eq!(tl.len(), 9);
    let flags: Vec<bool> = tl.iter().map(|i| i.reconstructed).collect();
    assert_eq!(
        flags,
        [false, true, true, true, true, true, true, false, false]
    );
}
