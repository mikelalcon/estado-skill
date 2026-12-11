mod common;
use common::*;

fn run(root: &std::path::Path, home: &std::path::Path, a: &[&str]) -> assert_cmd::assert::Assert {
    estado(root, home).args(a).assert()
}

#[test]
fn describe_and_context_write_events_with_hyphen_text() {
    let (_d, root, home) = project();
    ok(&root, &home, &["add", "A"]);
    ok(&root, &home, &["add", "1", "B"]);
    assert_eq!(
        ok(&root, &home, &["describe", "1", "- goal\nline two"]),
        "1 DESCRIBED"
    );
    assert_eq!(
        ok(&root, &home, &["context", "1.1", "-x changed"]),
        "1.1 CONTEXT"
    );
    let l = log(&root);
    assert_eq!(l[3], format!("{T} TASK_DESCRIBED 1 \"- goal\\nline two\""));
    assert_eq!(l[4], format!("{T} SUBTASK_CONTEXT 1.1 \"-x changed\""));
}

#[test]
fn unknown_or_deleted_id_exits_2() {
    let (_d, root, home) = project();
    run(&root, &home, &["describe", "9", "x"]).code(2);
    run(&root, &home, &["context", "9.1", "x"]).code(2);
    ok(&root, &home, &["add", "A"]);
    ok(&root, &home, &["delete", "1"]);
    run(&root, &home, &["context", "1", "x"]).code(2);
}

#[test]
fn text_over_16_kib_exits_2() {
    let (_d, root, home) = project();
    ok(&root, &home, &["add", "A"]);
    let big = "x".repeat(16 * 1024 + 1);
    let n = log(&root).len();
    run(&root, &home, &["describe", "1", &big])
        .code(2)
        .stderr(predicates::str::contains("16 KiB"));
    run(&root, &home, &["context", "1", &big]).code(2);
    assert_eq!(log(&root).len(), n);
    let max = "x".repeat(16 * 1024);
    ok(&root, &home, &["describe", "1", &max]);
}

#[test]
fn detail_on_twice_writes_once() {
    let (_d, root, home) = project();
    assert_eq!(ok(&root, &home, &["detail", "on", "handoff"]), "DETAIL ON");
    assert_eq!(ok(&root, &home, &["detail", "on"]), "DETAIL ON");
    assert_eq!(
        log(&root),
        [
            "# estado log v1".to_string(),
            format!("{T} DETAIL_ON \"handoff\"")
        ]
    );
    assert_eq!(ok(&root, &home, &["detail", "off"]), "DETAIL OFF");
    assert_eq!(ok(&root, &home, &["detail", "off"]), "DETAIL OFF");
    assert_eq!(log(&root).len(), 3);
    run(&root, &home, &["detail", "maybe"]).code(2);
}

#[test]
fn init_detail_writes_detail_on_first() {
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    let (home, root) = (base.join("home"), base.join("proj"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    ok(&root, &home, &["init", "--detail"]);
    assert_eq!(
        log(&root),
        ["# estado log v1".to_string(), format!("{T} DETAIL_ON")]
    );
    // idempotent when already on
    ok(&root, &home, &["init", "--detail"]);
    assert_eq!(log(&root).len(), 2);
    // an existing log with other events is refused
    let (_d2, root2, home2) = project();
    ok(&root2, &home2, &["add", "A"]);
    run(&root2, &home2, &["init", "--detail"]).code(2);
}

#[test]
fn status_shows_detail_line_but_no_texts() {
    let (_d, root, home) = project();
    assert!(!ok(&root, &home, &["status"]).contains("DETAIL ON"));
    ok(&root, &home, &["detail", "on"]);
    ok(&root, &home, &["add", "A"]);
    ok(&root, &home, &["start", "1"]);
    ok(&root, &home, &["describe", "1", "SECRETBRIEF goal"]);
    ok(&root, &home, &["context", "1", "SECRETCTX note"]);
    let s = ok(&root, &home, &["status"]);
    assert_eq!(s.lines().nth(1), Some("DETAIL ON"));
    assert!(!s.contains("SECRET"), "{s}");
    let f = ok(&root, &home, &["status", "--full"]);
    assert!(f.contains("described") && f.contains("1 context"), "{f}");
    assert!(
        !f.contains("SECRETBRIEF") && !f.contains("SECRETCTX"),
        "{f}"
    );
}

#[test]
fn session_start_line_only_when_on_for_every_agent() {
    let (_d, root, home) = project();
    let start = |agent: &str| {
        let stdin = format!(r#"{{"session_id":"s-{agent}","cwd":"{}"}}"#, root.display());
        let o = estado(&root, &home)
            .args(["hook", agent, "session-start"])
            .write_stdin(stdin)
            .output()
            .unwrap();
        String::from_utf8(o.stdout).unwrap()
    };
    for a in ["claude", "codex", "antigravity"] {
        assert!(!start(a).contains("Detail mode is on"), "{a}");
    }
    ok(&root, &home, &["detail", "on"]);
    for a in ["claude", "codex", "antigravity"] {
        let out = start(a);
        assert!(
            out.contains("Detail mode is on: give every task a brief"),
            "{a}: {out}"
        );
        assert!(out.contains("estado context ID"), "{a}");
    }
}

#[test]
fn import_accepts_detail_events() {
    let (_d, root, home) = project();
    std::fs::write(
        root.join(".estado/b.txt"),
        "# estado log v1\n2026-12-01T09:00:00+00:00 NEW_TASK 1 \"A\"\nTASK_DESCRIBED 1 \"brief\\nmore\"\nTASK_CONTEXT 1 \"ctx\"\nDETAIL_ON\n",
    )
    .unwrap();
    run(&root, &home, &["import", ".estado/b.txt"]).success();
    let b = estado::store::Store::new(root.clone()).board().unwrap();
    assert!(b.detail);
    let t = b.current().task("1".parse().unwrap()).unwrap();
    assert_eq!(t.description.as_deref(), Some("brief\nmore"));
    assert_eq!(t.context.len(), 1);
}

#[test]
fn handoff_prints_brief_and_scopes_to_a_task() {
    let (_d, root, home) = project();
    ok(&root, &home, &["detail", "on"]);
    ok(&root, &home, &["add", "Parser"]);
    ok(&root, &home, &["add", "1", "Lexer"]);
    ok(&root, &home, &["describe", "1", "Parse it.\nNo allocs."]);
    ok(&root, &home, &["context", "1.1", "lexer done"]);
    let all = ok(&root, &home, &["handoff"]);
    assert!(all.starts_with("# Handoff: "), "{all}");
    assert!(all.contains("Parse it.\nNo allocs."));
    assert!(all.contains("lexer done"));
    assert!(all.contains("Generated 2026-12-10 15:12."));
    let one = ok(&root, &home, &["handoff", "1.1"]);
    assert!(one.contains("task 1.1") && one.contains("lexer done"));
    assert!(one.contains("**Parent description**") && one.contains("No allocs."));
    // -C works from another folder
    let o = estado(&home, &home)
        .args(["-C", root.to_str().unwrap(), "handoff"])
        .assert()
        .success();
    assert!(String::from_utf8_lossy(&o.get_output().stdout).contains("# Handoff"));
}

#[test]
fn handoff_unknown_id_or_no_project_exits_2() {
    let (_d, root, home) = project();
    ok(&root, &home, &["add", "A"]);
    run(&root, &home, &["handoff", "9"]).code(2);
    ok(&root, &home, &["delete", "1"]);
    run(&root, &home, &["handoff", "1"]).code(2);
    let d = tempfile::tempdir().unwrap();
    run(d.path(), &home, &["handoff"]).code(2);
}
