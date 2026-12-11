mod common;
use common::*;

fn run(root: &std::path::Path, home: &std::path::Path, a: &[&str]) -> assert_cmd::assert::Assert {
    estado(root, home).args(a).assert()
}

fn hook(root: &std::path::Path, home: &std::path::Path, event: &str, session: &str) -> String {
    let stdin = format!(r#"{{"session_id":"{session}","cwd":"{}"}}"#, root.display());
    let o = estado(root, home)
        .args(["hook", "claude", event])
        .write_stdin(stdin)
        .output()
        .unwrap();
    String::from_utf8(o.stdout).unwrap()
}

#[test]
fn message_writes_the_line_and_prints_its_id() {
    let (_d, root, home) = project();
    assert_eq!(
        ok(&root, &home, &["message", "idea", "Add a dark theme"]),
        "M1 SENT"
    );
    assert_eq!(
        log(&root).last().unwrap(),
        &format!("{T} MESSAGE M1 idea \"Add a dark theme\"")
    );
    assert_eq!(
        ok(
            &root,
            &home,
            &["message", "focus", "--from", "pixel", "--", "-x first"]
        ),
        "M2 SENT"
    );
    assert_eq!(
        log(&root).last().unwrap(),
        &format!("{T} MESSAGE M2 focus \"-x first\" \"pixel\"")
    );
}

#[test]
fn bad_messages_exit_2_and_write_nothing() {
    let (_d, root, home) = project();
    let n = log(&root).len();
    run(&root, &home, &["message", "idea", "  "]).code(2);
    run(
        &root,
        &home,
        &["message", "idea", &"x".repeat(16 * 1024 + 1)],
    )
    .code(2);
    run(&root, &home, &["message", "shout", "hey"]).code(2);
    run(
        &root,
        &home,
        &["message", "idea", "hi", "--from", "two words"],
    )
    .code(2);
    assert_eq!(log(&root).len(), n);
}

#[test]
fn status_lists_waiting_messages_until_delivered() {
    let (_d, root, home) = project();
    ok(&root, &home, &["message", "idea", "Add a dark theme"]);
    let s = ok(&root, &home, &["status"]);
    assert!(
        s.contains("MESSAGE M1 idea \"Add a dark theme\" WAITING"),
        "{s}"
    );
    hook(&root, &home, "prompt", "s1");
    let s = ok(&root, &home, &["status"]);
    assert!(!s.contains("WAITING"), "{s}");
}

#[test]
fn the_prompt_hook_delivers_once_with_the_right_words() {
    let (_d, root, home) = project();
    ok(&root, &home, &["message", "idea", "Add a dark theme"]);
    let out = hook(&root, &home, "prompt", "s1");
    assert!(
        out.contains("The user sent an idea from the estado viewer: \\\"Add a dark theme\\\"")
            && out.contains("estado add"),
        "{out}"
    );
    assert!(log(&root).last().unwrap().ends_with("MESSAGE_DELIVERED M1"));
    let again = hook(&root, &home, "prompt", "s1");
    assert!(!again.contains("Add a dark theme"), "{again}");
    ok(
        &root,
        &home,
        &["message", "focus", "Fix the build first", "--from", "pixel"],
    );
    let out = hook(&root, &home, "prompt", "s1");
    assert!(
        out.contains("The user asks you to focus on: \\\"Fix the build first\\\" (from pixel)")
            && out.contains("say in one line what you will do"),
        "{out}"
    );
}

#[test]
fn a_message_survives_clean_and_reaches_the_next_session() {
    let (_d, root, home) = project();
    ok(&root, &home, &["message", "idea", "Add a dark theme"]);
    ok(&root, &home, &["clean", "fresh start"]);
    let out = hook(&root, &home, "session-start", "s2");
    assert!(out.contains("Add a dark theme"), "{out}");
}

#[test]
fn import_accepts_messages_and_rejects_unknown_deliveries() {
    let (_d, root, home) = project();
    std::fs::write(
        root.join(".estado/b.txt"),
        "# estado log v1\n2026-12-01T09:00:00+00:00 MESSAGE M1 idea \"x\"\n",
    )
    .unwrap();
    run(&root, &home, &["import", ".estado/b.txt"]).success();
    std::fs::write(root.join(".estado/c.txt"), "MESSAGE_DELIVERED M9\n").unwrap();
    run(&root, &home, &["import", ".estado/c.txt"]).code(2);
}
