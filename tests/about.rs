mod common;
use common::*;

fn run(root: &std::path::Path, home: &std::path::Path, a: &[&str]) -> assert_cmd::assert::Assert {
    estado(root, home).args(a).assert()
}

fn session_start(root: &std::path::Path, home: &std::path::Path, agent: &str) -> String {
    let stdin = format!(r#"{{"session_id":"s-{agent}","cwd":"{}"}}"#, root.display());
    let o = estado(root, home)
        .args(["hook", agent, "session-start"])
        .write_stdin(stdin)
        .output()
        .unwrap();
    String::from_utf8(o.stdout).unwrap()
}

#[test]
fn about_writes_the_event_and_latest_wins() {
    let (_d, root, home) = project();
    assert_eq!(ok(&root, &home, &["about", "- a voxel game"]), "ABOUT SET");
    assert_eq!(ok(&root, &home, &["about", "A voxel RPG"]), "ABOUT SET");
    // The same text again writes nothing.
    assert_eq!(ok(&root, &home, &["about", "A voxel RPG"]), "ABOUT SET");
    assert_eq!(
        log(&root)[1..],
        [
            format!("{T} PROJECT_ABOUT \"- a voxel game\""),
            format!("{T} PROJECT_ABOUT \"A voxel RPG\""),
        ]
    );
}

#[test]
fn about_over_100_characters_or_blank_or_multiline_exits_2() {
    let (_d, root, home) = project();
    let n = log(&root).len();
    run(&root, &home, &["about", &"é".repeat(101)])
        .code(2)
        .stderr(predicates::str::contains("101 characters, max 100"));
    run(&root, &home, &["about", "  "]).code(2);
    run(&root, &home, &["about", "two\nlines"]).code(2);
    assert_eq!(log(&root).len(), n);
    // 100 characters, not bytes.
    ok(&root, &home, &["about", &"é".repeat(100)]);
}

#[test]
fn about_survives_clean_and_shows_in_status_and_handoff() {
    let (_d, root, home) = project();
    assert!(!ok(&root, &home, &["status"]).contains("ABOUT"));
    ok(&root, &home, &["about", "A voxel RPG"]);
    ok(&root, &home, &["clean", "fresh"]);
    let s = ok(&root, &home, &["status"]);
    assert_eq!(s.lines().nth(1), Some("ABOUT \"A voxel RPG\""), "{s}");
    let h = ok(&root, &home, &["handoff"]);
    assert!(h.contains("A voxel RPG"), "{h}");
}

#[test]
fn session_start_asks_for_a_description_until_there_is_one() {
    let (_d, root, home) = project();
    for a in ["claude", "codex", "antigravity"] {
        let out = session_start(&root, &home, a);
        assert!(
            out.contains("This project has no description yet") && out.contains("estado about"),
            "{a}: {out}"
        );
    }
    ok(&root, &home, &["about", "A voxel RPG"]);
    for a in ["claude", "codex", "antigravity"] {
        let out = session_start(&root, &home, a);
        assert!(!out.contains("no description yet"), "{a}: {out}");
        assert!(out.contains("ABOUT \\\"A voxel RPG\\\""), "{a}: {out}");
    }
}

#[test]
fn import_accepts_and_checks_about() {
    let (_d, root, home) = project();
    std::fs::write(
        root.join(".estado/b.txt"),
        "# estado log v1\n2026-12-01T09:00:00+00:00 PROJECT_ABOUT \"From the plan\"\n",
    )
    .unwrap();
    run(&root, &home, &["import", ".estado/b.txt"]).success();
    let b = estado::store::Store::new(root.clone()).board().unwrap();
    assert_eq!(b.about.as_deref(), Some("From the plan"));
    std::fs::write(
        root.join(".estado/c.txt"),
        format!("PROJECT_ABOUT \"{}\"\n", "x".repeat(101)),
    )
    .unwrap();
    run(&root, &home, &["import", ".estado/c.txt"]).code(2);
}

#[test]
fn about_trims_spaces_and_names_the_problem() {
    let (_d, root, home) = project();
    ok(&root, &home, &["about", "  A voxel RPG  "]);
    ok(&root, &home, &["about", "A voxel RPG"]);
    assert_eq!(
        log(&root)[1..],
        [format!("{T} PROJECT_ABOUT \"A voxel RPG\"")]
    );
    run(&root, &home, &["about", "a\tb"])
        .code(2)
        .stderr(predicates::str::contains("no line breaks or tabs"));
}
