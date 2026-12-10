//! The Antigravity target: `~/.gemini/config/{skills/estado, rules/estado.md, hooks.json}` and
//! the CLI allowlist `~/.gemini/antigravity-cli/settings.json`.

use super::claude::{array, bad, child, obj, quote_exe, remove_from};
use super::ops::is_estado_hook;
use super::{JsonEdit, Op};
use crate::assets;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const HOOK_NAME: &str = "estado";
const ALLOW: &str = "command(estado)";
const EVENTS: [(&str, &str); 3] = [
    ("SessionStart", "session-start"),
    ("PreInvocation", "prompt"),
    ("Stop", "stop"),
];

fn config(home: &Path) -> PathBuf {
    home.join(".gemini").join("config")
}

fn settings(home: &Path) -> PathBuf {
    home.join(".gemini")
        .join("antigravity-cli")
        .join("settings.json")
}

pub fn install_ops(home: &Path, exe: &Path) -> Vec<Op> {
    let skill = config(home).join("skills").join("estado");
    let mut ops: Vec<Op> = assets::skill_files()
        .iter()
        .map(|(rel, content)| Op::WriteFile {
            path: skill.join(rel),
            content: content.to_string(),
        })
        .collect();
    ops.push(Op::WriteFile {
        path: config(home).join("rules").join("estado.md"),
        content: format!(
            "---\ntrigger: always_on\n---\n{}\n",
            assets::ALWAYS_ON.trim_end()
        ),
    });
    ops.push(Op::EditJson {
        path: config(home).join("hooks.json"),
        edit: JsonEdit::AntigravityHooksInstall {
            exe: exe.to_path_buf(),
        },
    });
    ops.push(Op::EditJson {
        path: settings(home),
        edit: JsonEdit::AntigravityCliAllow,
    });
    ops
}

pub fn uninstall_ops(home: &Path) -> Vec<Op> {
    vec![
        Op::RemovePath {
            path: config(home).join("skills").join("estado"),
        },
        Op::RemovePath {
            path: config(home).join("rules").join("estado.md"),
        },
        Op::EditJson {
            path: config(home).join("hooks.json"),
            edit: JsonEdit::AntigravityHooksUninstall,
        },
        Op::EditJson {
            path: settings(home),
            edit: JsonEdit::AntigravityCliUnallow,
        },
    ]
}

pub fn notes(installing: bool) -> Vec<String> {
    if installing {
        vec!["antigravity: the CLI allowlist is set. For the App/IDE, allow the command `estado` once in Settings > General > Global Permissions (or Settings > Projects)".into()]
    } else {
        vec!["antigravity: if you allowed `estado` in the App/IDE Settings, remove it there".into()]
    }
}

pub(super) fn hooks_install(v: &mut Value, exe: &Path) -> Result<(), String> {
    let root = obj(v, "hooks.json")?;
    let exe = quote_exe(exe);
    let mut ours = serde_json::Map::new();
    for (event, arg) in EVENTS {
        ours.insert(
            event.into(),
            json!([{"type": "command", "command": format!("{exe} hook antigravity {arg}")}]),
        );
    }
    // Replaces our named entry in place; other hook names are untouched.
    root.insert(HOOK_NAME.into(), Value::Object(ours));
    Ok(())
}

/// Every command string in a hook-name entry, in either documented entry shape.
fn commands(entry: &Value) -> Result<Vec<&str>, String> {
    let events = entry.as_object().ok_or_else(|| bad(HOOK_NAME))?;
    let mut out = Vec::new();
    for list in events.values().filter_map(Value::as_array) {
        for e in list {
            if let Some(c) = e.get("command").and_then(Value::as_str) {
                out.push(c);
            }
            for h in e
                .get("hooks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(c) = h.get("command").and_then(Value::as_str) {
                    out.push(c);
                }
            }
        }
    }
    Ok(out)
}

pub(super) fn hooks_uninstall(v: &mut Value) -> Result<(), String> {
    let root = obj(v, "hooks.json")?;
    let Some(entry) = root.get(HOOK_NAME) else {
        return Ok(());
    };
    if !commands(entry)?.iter().all(|c| is_estado_hook(c)) {
        return Err(format!(
            "the '{HOOK_NAME}' hook entry holds commands that are not estado's"
        ));
    }
    root.shift_remove(HOOK_NAME);
    Ok(())
}

pub(super) fn cli_allow(v: &mut Value) -> Result<(), String> {
    let root = obj(v, "settings.json")?;
    let allow = array(child(root, "permissions")?, "allow")?;
    if !allow.iter().any(|x| x == ALLOW) {
        allow.push(json!(ALLOW));
    }
    Ok(())
}

pub(super) fn cli_unallow(v: &mut Value) -> Result<(), String> {
    remove_from(obj(v, "settings.json")?, "permissions", "allow", ALLOW)
}
