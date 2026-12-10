mod common;
use common::estado;
use estado::assets;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

const SETTINGS: &str = r#"{"permissions":{"allow":["Bash(ls:*)"]},"hooks":{"Stop":[{"hooks":[{"type":"command","command":"say done"}]}]}}"#;

fn setup(settings: Option<&str>) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let c = home.path().join(".claude");
    fs::create_dir_all(&c).unwrap();
    fs::write(c.join("CLAUDE.md"), "# mine").unwrap();
    if let Some(s) = settings {
        fs::write(c.join("settings.json"), s).unwrap();
    }
    home
}

fn run(home: &Path, args: &[&str]) -> assert_cmd::assert::Assert {
    estado(home, home).args(args).assert()
}

fn settings(home: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap()).unwrap()
}

fn commands(v: &Value, event: &str) -> Vec<String> {
    v["hooks"][event]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|e| e["hooks"].as_array().unwrap())
        .map(|h| h["command"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn claude_install_writes_everything_and_backs_up() {
    let home = setup(Some(SETTINGS));
    let h = home.path();
    run(h, &["install", "--claude"]).code(0);
    assert_eq!(
        fs::read_to_string(h.join(".claude/skills/estado/SKILL.md")).unwrap(),
        assets::SKILL_MD
    );
    assert_eq!(
        fs::read_to_string(h.join(".claude/skills/estado/references/format.md")).unwrap(),
        assets::FORMAT_MD
    );
    let md = fs::read_to_string(h.join(".claude/CLAUDE.md")).unwrap();
    assert!(md.starts_with("# mine\n"));
    assert!(md.contains("<!-- estado:begin -->"));
    let s = settings(h);
    let allow = s["permissions"]["allow"].as_array().unwrap();
    assert!(allow.contains(&json!("Bash(ls:*)")) && allow.contains(&json!("Bash(estado:*)")));
    let stop = commands(&s, "Stop");
    assert!(stop.contains(&"say done".to_string()));
    assert_eq!(
        stop.iter()
            .filter(|c| c.ends_with(" hook claude stop"))
            .count(),
        1
    );
    for e in s["hooks"]["SessionStart"].as_array().unwrap() {
        assert_eq!(e["matcher"], "startup|resume|compact|clear");
    }
    assert!(s["hooks"]["UserPromptSubmit"].is_array());
    assert!(
        s["sandbox"]["excludedCommands"]
            .as_array()
            .unwrap()
            .contains(&json!("estado"))
    );
    let backups: Vec<_> = glob_backups(h);
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(fs::read_to_string(&backups[0]).unwrap(), SETTINGS);
}

fn glob_backups(home: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for d in fs::read_dir(home.join(".estado/backups"))
        .unwrap()
        .flatten()
    {
        let p = d.path().join(".claude/settings.json");
        if p.is_file() {
            out.push(p);
        }
    }
    out
}

#[test]
fn install_is_idempotent() {
    let home = setup(Some(SETTINGS));
    let h = home.path();
    run(h, &["install", "--claude"]).code(0);
    let first = fs::read_to_string(h.join(".claude/settings.json")).unwrap();
    run(h, &["install", "--claude"]).code(0);
    assert_eq!(
        fs::read_to_string(h.join(".claude/settings.json")).unwrap(),
        first
    );
    let s = settings(h);
    assert_eq!(
        commands(&s, "Stop")
            .iter()
            .filter(|c| c.contains("hook claude stop"))
            .count(),
        1
    );
    let allow = s["permissions"]["allow"].as_array().unwrap();
    assert_eq!(allow.iter().filter(|x| *x == "Bash(estado:*)").count(), 1);
    let md = fs::read_to_string(h.join(".claude/CLAUDE.md")).unwrap();
    assert_eq!(md.matches("<!-- estado:begin -->").count(), 1);
    // the first backup still holds the user's original file
    assert_eq!(fs::read_to_string(&glob_backups(h)[0]).unwrap(), SETTINGS);
}

#[test]
fn uninstall_restores_user_content() {
    let home = setup(Some(SETTINGS));
    let h = home.path();
    run(h, &["install", "--claude"]).code(0);
    run(h, &["uninstall", "--claude"]).code(0);
    let want: Value = serde_json::from_str(SETTINGS).unwrap();
    assert_eq!(settings(h), want);
    assert_eq!(
        fs::read_to_string(h.join(".claude/CLAUDE.md")).unwrap(),
        "# mine\n"
    );
    assert!(!h.join(".claude/skills/estado").exists());
}

#[test]
fn dry_run_changes_nothing() {
    let home = setup(Some(SETTINGS));
    let h = home.path();
    let out = run(h, &["install", "--claude", "--dry-run"]).code(0);
    let text = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    assert!(
        text.contains("settings.json") && text.contains('+'),
        "{text}"
    );
    assert_eq!(
        fs::read_to_string(h.join(".claude/settings.json")).unwrap(),
        SETTINGS
    );
    assert_eq!(
        fs::read_to_string(h.join(".claude/CLAUDE.md")).unwrap(),
        "# mine"
    );
    assert!(!h.join(".claude/skills").exists());
    assert!(!h.join(".estado").exists());
}

#[test]
fn invalid_settings_json_aborts_target() {
    let home = setup(Some("{ not json"));
    let h = home.path();
    run(h, &["install", "--claude"])
        .code(3)
        .stderr(predicates::str::contains("not valid JSON; left untouched"));
    assert_eq!(
        fs::read_to_string(h.join(".claude/settings.json")).unwrap(),
        "{ not json"
    );
    assert!(!h.join(".claude/skills").exists());
    assert_eq!(
        fs::read_to_string(h.join(".claude/CLAUDE.md")).unwrap(),
        "# mine"
    );
}

#[test]
fn detects_agents() {
    let home = setup(None);
    let h = home.path();
    run(h, &["install"]).code(0);
    assert!(h.join(".claude/skills/estado/SKILL.md").is_file());
    assert!(
        !h.join(".codex").exists() && !h.join(".gemini").exists() && !h.join(".agents").exists()
    );
    assert_eq!(
        settings(h)["permissions"]["allow"],
        json!(["Bash(estado:*)"])
    );
}

#[test]
fn exe_with_spaces_is_quoted_and_recognised() {
    use estado::install::{JsonEdit, Op, apply};
    let home = setup(Some(SETTINGS));
    let h = home.path();
    let edit = |exe: &str| Op::EditJson {
        path: h.join(".claude/settings.json"),
        edit: JsonEdit::ClaudeInstall { exe: exe.into() },
    };
    apply(&[edit("/old dir/estado")], h, "s1", false).unwrap();
    apply(&[edit("/new/estado")], h, "s2", false).unwrap();
    let s = settings(h);
    let stop: Vec<_> = commands(&s, "Stop")
        .into_iter()
        .filter(|c| c.contains("hook claude"))
        .collect();
    assert_eq!(stop, vec!["/new/estado hook claude stop"]);
    apply(&[edit("/a b/estado")], h, "s3", false).unwrap();
    assert!(
        commands(&settings(h), "Stop").contains(&"\"/a b/estado\" hook claude stop".to_string())
    );
}
