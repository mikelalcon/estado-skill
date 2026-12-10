//! `estado hook AGENT EVENT`: silent, fast, never failing glue for agent hooks.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::event::Event;
use crate::status::{self, StatusOpts};
use crate::store::Store;
use crate::{git, project, registry};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Antigravity,
}

impl Agent {
    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Antigravity => "antigravity",
        }
    }
}

impl FromStr for Agent {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        match s {
            "claude" => Ok(Agent::Claude),
            "codex" => Ok(Agent::Codex),
            "antigravity" => Ok(Agent::Antigravity),
            _ => Err(()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookEvent {
    SessionStart,
    Prompt,
    Stop,
}

impl FromStr for HookEvent {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        match s {
            "session-start" => Ok(HookEvent::SessionStart),
            "prompt" => Ok(HookEvent::Prompt),
            "stop" => Ok(HookEvent::Stop),
            _ => Err(()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct HookInput {
    pub session_id: Option<String>,
    pub cwd: PathBuf,
    pub continuing: bool,
    /// SessionStart `source`: "startup", "resume", "clear" or "compact".
    /// Absent (Codex, Antigravity) means "startup".
    pub source: Option<String>,
}

fn first_str(v: &serde_json::Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(|x| x.as_str()))
        .filter(|s| !s.is_empty())
        .map(String::from)
}

pub fn parse_input(json: &str, fallback_cwd: &Path) -> HookInput {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or(serde_json::Value::Null);
    let continuing = ["stop_hook_active", "continuationActive"]
        .iter()
        .any(|k| v.get(*k).and_then(|x| x.as_bool()) == Some(true));
    HookInput {
        session_id: first_str(
            &v,
            &[
                "session_id",
                "sessionId",
                "conversation_id",
                "conversationId",
            ],
        ),
        cwd: first_str(&v, &["cwd", "workspace", "workingDirectory"])
            .map(PathBuf::from)
            .unwrap_or_else(|| fallback_cwd.to_path_buf()),
        continuing,
        source: first_str(&v, &["source"]),
    }
}

pub fn session_start_json(agent: Agent, context: &str) -> String {
    let v = match agent {
        Agent::Claude | Agent::Codex => serde_json::json!({
            "hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": context}
        }),
        Agent::Antigravity => serde_json::json!({
            "injectSteps": [{"systemMessage": {"systemMessage": context}}]
        }),
    };
    v.to_string()
}

/// Context for a prompt hook: Claude and Codex take `additionalContext`,
/// Antigravity's PreInvocation takes `injectSteps` (docs/research.md).
pub fn prompt_json(agent: Agent, context: &str) -> String {
    let v = match agent {
        Agent::Claude | Agent::Codex => serde_json::json!({
            "hookSpecificOutput": {"hookEventName": "UserPromptSubmit", "additionalContext": context}
        }),
        Agent::Antigravity => serde_json::json!({
            "injectSteps": [{"systemMessage": {"systemMessage": context}}]
        }),
    };
    v.to_string()
}

const WAIT_HINT: &str = "Keep `estado wait` running in the background (Bash run_in_background). When it ends, do what it printed, then start it again. Main session only; never in subagents.";

/// Recalled questions as instruction lines; an error is logged and delivers nothing.
fn deliver(store: &Store, now: &jiff::ZonedDateTime) -> Vec<String> {
    crate::recall::deliver_at(store, now).unwrap_or_else(|e| {
        eprintln!("estado hook: cannot deliver recalled questions: {e}");
        Vec::new()
    })
}

pub fn stop_json(agent: Agent, reason: &str) -> String {
    let decision = match agent {
        Agent::Claude | Agent::Codex => "block",
        Agent::Antigravity => "continue",
    };
    serde_json::json!({"decision": decision, "reason": reason}).to_string()
}

const STOP_REASON: &str = "estado: you changed files this turn but logged nothing — log progress (estado progress/done/ask …), then finish.";
const NUDGED: &str = "nudged";
const ACTIVE_WINDOW_SECS: i64 = 600;

fn turn_file(root: &Path, session_id: Option<&str>) -> PathBuf {
    let name = match session_id {
        Some(id) if !id.is_empty() => id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect(),
        _ => "default".to_string(),
    };
    root.join(project::DIR).join("turn").join(name)
}

fn log_len(store: &Store) -> u64 {
    std::fs::metadata(store.log_path()).map_or(0, |m| m.len())
}

pub fn run(
    agent: Agent,
    event: HookEvent,
    input: &HookInput,
    home: Option<&Path>,
    now: &jiff::ZonedDateTime,
) -> Option<String> {
    let root = project::find_root(&input.cwd, home)?;
    let store = Store::new(root.clone());
    if event == HookEvent::Stop {
        return stop(agent, input, &root, &store);
    }

    // Warning first: it must look at the log before this session is appended.
    let mut warning = None;
    if event == HookEvent::SessionStart
        && let Ok(board) = store.board()
        && let Some(last) = board.current().sessions.last()
        && !matches!(input.source.as_deref(), Some("clear" | "compact"))
        && Some(&last.id) != input.session_id.as_ref()
        && let Some(at) = board.last_at
        && now.timestamp().as_second() - at.as_second() <= ACTIVE_WINDOW_SECS
    {
        let short: String = last.id.chars().take(8).collect();
        warning = Some(format!(
            "WARNING another session ({} {short}…) looks active here; estado supports one main session per project.",
            last.agent
        ));
    }

    // An id with spaces or quotes would render an unparseable SESSION line.
    let valid_id = input
        .session_id
        .as_ref()
        .filter(|id| crate::commands::word("session id", id).is_ok());
    if let Some(id) = valid_id {
        let res = store.transact_opt_at(now, |b| {
            if b.current().sessions.iter().any(|s| &s.id == id) {
                return Ok(None);
            }
            Ok(Some(Event::Session {
                agent: agent.name().to_string(),
                id: id.clone(),
                folder: Some(input.cwd.display().to_string()),
            }))
        });
        if let Err(e) = res {
            eprintln!("estado hook: cannot record session: {e}");
        }
    }
    if let Some(h) = home
        && let Err(e) = registry::add(h, &root)
    {
        eprintln!("estado hook: cannot register project: {e}");
    }

    match event {
        HookEvent::SessionStart => {
            let board = store.board().ok()?;
            let opts = StatusOpts {
                full: false,
                now: now.timestamp(),
                home: home.map(Path::to_path_buf),
                git_repo: git::is_repo(&root),
            };
            let mut ctx = status::render(&board, &project::name(&root), &opts);
            if let Some(w) = warning {
                ctx = format!("{w}\n{ctx}");
            }
            if agent == Agent::Claude {
                ctx.push_str(&format!("\n{WAIT_HINT}"));
            }
            for l in deliver(&store, now) {
                ctx.push_str(&format!("\n{l}"));
            }
            Some(session_start_json(agent, &ctx))
        }
        HookEvent::Prompt => {
            // Deliver before the baseline, so our own write is not "progress".
            let delivered = deliver(&store, now);
            let fp = git::turn_fingerprint(&input.cwd).unwrap_or_else(|| "-".into());
            let path = turn_file(&root, input.session_id.as_deref());
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            // A fresh baseline: also clears the "already nudged" marker.
            let _ = std::fs::write(&path, format!("{} {fp}", log_len(&store)));
            if delivered.is_empty() {
                return (agent == Agent::Antigravity).then(|| "{}".to_string());
            }
            Some(prompt_json(agent, &delivered.join("\n")))
        }
        HookEvent::Stop => None,
    }
}

fn stop(agent: Agent, input: &HookInput, root: &Path, store: &Store) -> Option<String> {
    if input.continuing {
        return None;
    }
    let path = turn_file(root, input.session_id.as_deref());
    let text = std::fs::read_to_string(&path).ok()?;
    let mut parts = text.trim().splitn(3, ' ');
    let (len, fp) = (parts.next()?, parts.next()?);
    if parts.next() == Some(NUDGED) {
        return None; // this turn already nudged once
    }
    if log_len(store) > len.parse::<u64>().ok()? || fp == "-" {
        return None;
    }
    if git::turn_fingerprint(&input.cwd).is_none_or(|now| now == fp) {
        return None;
    }
    // Self-limiting whatever the agent's loop-guard field says: the next
    // prompt hook writes a fresh baseline and re-arms the nudge.
    let _ = std::fs::write(&path, format!("{len} {fp} {NUDGED}"));
    Some(stop_json(agent, STOP_REASON))
}
