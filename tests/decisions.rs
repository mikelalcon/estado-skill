mod common;
use common::*;

#[test]
fn decide_records_alternatives_not_taken() {
    let (_d, root, home) = project();
    ok(&root, &home, &["add", "Saves"]);
    let d = ok(
        &root,
        &home,
        &[
            "decide",
            "1",
            "Compress saves with zstd: loads twice as fast",
            "--alt",
            "lz4: faster to write, but files are 40% bigger",
            "--alt",
            "- no compression: too big",
        ],
    );
    assert_eq!(d, "D1");
    assert_eq!(
        log(&root)[2..],
        [
            format!("{T} DECISION D1 1 \"Compress saves with zstd: loads twice as fast\""),
            format!("{T} DECISION_ALT D1 \"lz4: faster to write, but files are 40% bigger\""),
            format!("{T} DECISION_ALT D1 \"- no compression: too big\""),
        ]
    );
    let h = ok(&root, &home, &["handoff"]);
    assert!(
        h.contains("  - not chosen: \"lz4: faster to write, but files are 40% bigger\""),
        "{h}"
    );
    // A decision text starting with `-` goes after `--`; a plain one still works.
    assert_eq!(ok(&root, &home, &["decide", "--", "-v flag stays"]), "D2");
    assert_eq!(ok(&root, &home, &["decide", "go"]), "D3");
}

#[test]
fn bad_alternatives_exit_2_and_write_nothing() {
    let (_d, root, home) = project();
    let n = log(&root).len();
    estado(&root, &home)
        .args(["decide", "x", "--alt", " "])
        .assert()
        .code(2);
    estado(&root, &home)
        .args(["decide", "x", "--alt", &"y".repeat(201)])
        .assert()
        .code(2);
    assert_eq!(log(&root).len(), n);
    std::fs::write(
        root.join(".estado/b.txt"),
        "# estado log v1\n2026-12-01T09:00:00+00:00 DECISION_ALT D7 \"x\"\n",
    )
    .unwrap();
    estado(&root, &home)
        .args(["import", ".estado/b.txt"])
        .assert()
        .code(2);
}
