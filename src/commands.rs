//! Write verbs: validate against the current plan, then append one event.

use crate::cli::{Cmd, DetailState, RecallHow};
use crate::event::{Event, ReplyKind, Stall};
use crate::git;
use crate::ids::{DId, QId, TaskId};
use crate::replay::{Board, Plan, QState, Status};
use crate::store::{CmdError, Store};
use std::path::Path;

pub struct Outcome {
    pub stdout: String,
    pub warning: Option<String>,
}

fn usage<T>(m: impl Into<String>) -> Result<T, CmdError> {
    Err(CmdError::Usage(m.into()))
}

fn ok(stdout: String, warning: Option<String>) -> Outcome {
    Outcome { stdout, warning }
}

fn status_name(s: Status) -> &'static str {
    match s {
        Status::Defined => "DEFINED",
        Status::InProgress => "IN_PROGRESS",
        Status::Stalled => "STALLED",
        Status::Done => "DONE",
        Status::Failed => "FAILED",
        Status::Cancelled => "CANCELLED",
    }
}

fn state_name(s: &QState) -> &'static str {
    match s {
        QState::Open => "OPEN",
        QState::Answered(_) => "ANSWERED",
        QState::Retired(_) => "RETIRED",
    }
}

/// The task's current status; error if unknown or deleted.
fn live(plan: &Plan, id: TaskId) -> Result<Status, CmdError> {
    match plan.task(id) {
        Some(t) => Ok(t.status),
        None => usage(format!("unknown task id {id} in the current plan")),
    }
}

/// Warning when `verb` is odd from the task's current status.
fn odd(
    plan: &Plan,
    id: TaskId,
    verb: &str,
    allowed: &[Status],
) -> Result<Option<String>, CmdError> {
    let st = live(plan, id)?;
    Ok((!allowed.contains(&st))
        .then(|| format!("{id} is {}; {verb} is unusual here", status_name(st))))
}

fn open_question(plan: &Plan, q: QId) -> Result<(), CmdError> {
    match plan.questions.get(&q) {
        None => usage(format!("unknown question {q} in the current plan")),
        Some(x) if x.state != QState::Open => {
            usage(format!("{q} is not open (it is {})", state_name(&x.state)))
        }
        Some(_) => Ok(()),
    }
}

fn known_question(plan: &Plan, q: QId) -> Result<(), CmdError> {
    if plan.questions.contains_key(&q) {
        Ok(())
    } else {
        usage(format!("unknown question {q} in the current plan"))
    }
}

/// Longest description or context text, in bytes.
pub const MAX_TEXT: usize = 16 * 1024;

/// Longest project description, in characters: it has to fit one screen row.
pub const MAX_ABOUT: usize = 100;

/// Longest pick or option, in characters.
pub const MAX_CHOICE: usize = 200;

/// Most options one question offers: the viewer picks them with keys 1-9.
pub const MAX_OPTIONS: usize = 9;

fn choice_text(what: &str, text: &str) -> Result<(), CmdError> {
    let n = text.chars().count();
    if text.trim().is_empty() {
        return usage(format!("the {what} is empty"));
    }
    if n > MAX_CHOICE {
        return usage(format!(
            "the {what} is too long: {n} characters, max {MAX_CHOICE}"
        ));
    }
    Ok(())
}

/// The one validator for an event against the board: the same rules for the
/// write verbs and for `estado import`. `Ok(Some(w))` is a warning for an odd
/// transition; `Err` is a rejection.
pub fn check(board: &Board, ev: &Event) -> Result<Option<String>, CmdError> {
    let plan = board.current();
    const ACTIVE: &[Status] = &[Status::Defined, Status::InProgress, Status::Stalled];
    Ok(match ev {
        Event::NewTask { id, .. } => {
            if let Some(p) = id.parent() {
                live(plan, p)?;
            }
            None
        }
        Event::Start { id } => odd(plan, *id, "start", &[Status::Defined, Status::Failed])?,
        Event::Progress { id, .. } => odd(
            plan,
            *id,
            "progress",
            &[Status::Defined, Status::InProgress],
        )?,
        Event::Stall { id, on } => {
            let w = odd(plan, *id, "stall", &[Status::Defined, Status::InProgress])?;
            if let Stall::Question(q) = on {
                open_question(plan, *q)?;
            }
            w
        }
        Event::Resume { id, .. } => odd(plan, *id, "resume", &[Status::Stalled])?,
        Event::Done { id, .. } => odd(plan, *id, "done", ACTIVE)?,
        Event::Fail { id, .. } => odd(plan, *id, "fail", ACTIVE)?,
        Event::Cancel { id, .. } => odd(
            plan,
            *id,
            "cancel",
            &[
                Status::Defined,
                Status::InProgress,
                Status::Stalled,
                Status::Failed,
            ],
        )?,
        Event::Rename { id, .. }
        | Event::Delete { id, .. }
        | Event::Committed { id, .. }
        | Event::NoCommit { id, .. }
        | Event::Pushed { id, .. }
        | Event::Pr { id, .. } => {
            live(plan, *id)?;
            None
        }
        Event::Described { id, text } | Event::Context { id, text } => {
            live(plan, *id)?;
            if text.len() > MAX_TEXT {
                return usage(format!(
                    "text is {} bytes; the limit is {MAX_TEXT} (16 KiB)",
                    text.len()
                ));
            }
            None
        }
        Event::Ask { task, .. } => {
            if let Some(t) = task {
                live(plan, *t)?;
            }
            None
        }
        Event::Answer { q, .. } | Event::Retire { q, .. } => {
            open_question(plan, *q)?;
            None
        }
        Event::Recalled { q, reply } => {
            open_question(plan, *q)?;
            if let Some((_, t)) = reply {
                // A chosen option carries its number: "9. " on top of the option itself.
                if t.trim().is_empty() || t.chars().count() > MAX_CHOICE + 3 {
                    return usage(format!(
                        "the reply must be 1 to {} characters",
                        MAX_CHOICE + 3
                    ));
                }
            }
            None
        }
        Event::Delivered { q } => {
            open_question(plan, *q)?;
            if !plan.questions[q].recall_pending {
                return usage(format!("{q} has no recall pending"));
            }
            None
        }
        Event::Decide { q, task, .. } => {
            if let Some(q) = q {
                known_question(plan, *q)?;
            }
            if let Some(t) = task {
                live(plan, *t)?;
            }
            None
        }
        Event::Message { text, from, .. } => {
            if text.trim().is_empty() {
                return usage("the message is empty");
            }
            if text.len() > MAX_TEXT {
                return usage(format!(
                    "text is {} bytes; the limit is {MAX_TEXT} (16 KiB)",
                    text.len()
                ));
            }
            if let Some(f) = from {
                word("from", f)?;
            }
            None
        }
        Event::MessageReply { m, text } => {
            if !board.messages.contains_key(m) {
                return usage(format!("unknown message {m}"));
            }
            if text.trim().is_empty() || text.len() > MAX_TEXT {
                return usage("the reply must be 1 byte to 16 KiB of text");
            }
            None
        }
        Event::MessageDelivered { m } => {
            match board.messages.get(m) {
                None => return usage(format!("unknown message {m}")),
                Some(x) if x.delivered => return usage(format!("{m} was delivered already")),
                Some(_) => {}
            }
            None
        }
        Event::DecisionAlt { d, text } => {
            if !plan.decisions.iter().any(|x| x.d == *d) {
                return usage(format!("unknown decision {d} in the current plan"));
            }
            choice_text("alternative", text)?;
            None
        }
        Event::Pick { q, text, .. } => {
            open_question(plan, *q)?;
            choice_text("pick", text)?;
            None
        }
        Event::QOption { q, text } => {
            open_question(plan, *q)?;
            choice_text("option", text)?;
            if plan.questions[q].options.len() >= MAX_OPTIONS {
                return usage(format!(
                    "{q} has {MAX_OPTIONS} options already; at most 9 options"
                ));
            }
            None
        }
        Event::Priority { q, .. } => {
            open_question(plan, *q)?;
            None
        }
        Event::Why { q, text } => {
            open_question(plan, *q)?;
            if text.len() > MAX_TEXT {
                return usage(format!(
                    "text is {} bytes; the limit is {MAX_TEXT} (16 KiB)",
                    text.len()
                ));
            }
            None
        }
        Event::About { text } => {
            let n = text.chars().count();
            if text.trim().is_empty() {
                return usage("the description is empty");
            }
            if text.contains(char::is_control) {
                return usage("the description must be one line: no line breaks or tabs");
            }
            if n > MAX_ABOUT {
                return usage(format!(
                    "the description is too long: {n} characters, max {MAX_ABOUT}"
                ));
            }
            None
        }
        Event::Clean { .. }
        | Event::DetailOn { .. }
        | Event::DetailOff { .. }
        | Event::Session { .. }
        | Event::BackfillStart { .. }
        | Event::BackfillEnd { .. } => None,
    })
}

fn parse_pct(s: &str) -> Result<u8, CmdError> {
    let n = s.strip_suffix('%').unwrap_or(s);
    match n.parse::<u8>() {
        Ok(p) if p <= 100 && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => Ok(p),
        _ => usage(format!("progress must be 0-100 (40 or 40%), got {s:?}")),
    }
}

pub fn word(what: &str, s: &str) -> Result<String, CmdError> {
    if s.is_empty() || s.chars().any(|c| c.is_whitespace() || c == '"') {
        return usage(format!("{what} must be one word, got {s:?}"));
    }
    Ok(s.to_string())
}

fn task_arg(s: &str) -> Result<TaskId, CmdError> {
    s.parse()
        .or_else(|_| usage(format!("not a task id: {s:?}")))
}

fn word_to_q(s: &str) -> Result<QId, CmdError> {
    s.parse()
        .or_else(|_| usage(format!("not a question id: {s:?}")))
}

pub fn run_write(store: &Store, cmd: &Cmd, cwd: &Path) -> Result<Outcome, CmdError> {
    match cmd {
        Cmd::Add { args } => {
            let (parent, title) = match args.as_slice() {
                [t] => (None, t),
                [p, t] => (Some(task_arg(p)?), t),
                _ => return usage("usage: estado add [PARENT] \"title\""),
            };
            store.transact(|b| {
                let parent = match parent {
                    None => None,
                    Some(p) if p.is_sub() => {
                        return usage(format!("{p} is a subtask; subtasks cannot have subtasks"));
                    }
                    Some(p) => Some(p.task),
                };
                let id = b.alloc_task(parent);
                let ev = Event::NewTask {
                    id,
                    title: title.clone(),
                };
                check(b, &ev)?;
                Ok((ev, ok(id.to_string(), None)))
            })
        }
        Cmd::Start { id } => transition(store, *id, "IN_PROGRESS", |id| Event::Start { id }),
        Cmd::Progress { id, pct, msg, slow } => {
            let pct = parse_pct(pct)?;
            transition(store, *id, "IN_PROGRESS", |id| Event::Progress {
                id,
                pct,
                msg: msg.clone(),
                slow: slow.clone(),
            })
        }
        Cmd::Stall { id, on } => {
            let q = on.parse::<QId>().ok();
            store.transact(|b| {
                let on = match q {
                    Some(q) => Stall::Question(q),
                    None => Stall::Text(on.clone()),
                };
                let ev = Event::Stall { id: *id, on };
                let w = check(b, &ev)?;
                Ok((ev, ok(format!("{id} STALLED"), w)))
            })
        }
        Cmd::Resume { id, msg } => transition(store, *id, "IN_PROGRESS", |id| Event::Resume {
            id,
            msg: msg.clone(),
        }),
        Cmd::Done { id, msg } => transition(store, *id, "DONE", |id| Event::Done {
            id,
            msg: msg.clone(),
        }),
        Cmd::Fail { id, reason } => transition(store, *id, "FAILED", |id| Event::Fail {
            id,
            reason: reason.clone(),
        }),
        Cmd::Cancel { id, reason } => transition(store, *id, "CANCELLED", |id| Event::Cancel {
            id,
            reason: reason.clone(),
        }),
        Cmd::Rename { id, title } => transition(store, *id, "RENAMED", |id| Event::Rename {
            id,
            title: title.clone(),
        }),
        Cmd::Delete { id, reason } => transition(store, *id, "DELETED", |id| Event::Delete {
            id,
            reason: reason.clone(),
        }),
        Cmd::Committed { id, sha } => {
            let sha = match sha {
                Some(s) => word("SHA", s)?,
                None => {
                    if !git::is_repo(cwd) {
                        return usage("not in a git repository; pass a SHA");
                    }
                    git::head_short(cwd).map_or_else(|| usage("no commits yet; pass a SHA"), Ok)?
                }
            };
            let label = format!("COMMITTED {sha}");
            transition(store, *id, &label, |id| Event::Committed {
                id,
                sha: sha.clone(),
            })
        }
        Cmd::NoCommit { id, reason } => transition(store, *id, "NO_COMMIT", |id| Event::NoCommit {
            id,
            reason: reason.clone(),
        }),
        Cmd::Pushed { id, target } => {
            let target = match target {
                Some(t) => word("target", t)?,
                None => git::upstream(cwd).map_or_else(
                    || usage("no upstream; pass REMOTE/BRANCH"),
                    |u| word("target", &u),
                )?,
            };
            let label = format!("PUSHED {target}");
            transition(store, *id, &label, |id| Event::Pushed {
                id,
                target: target.clone(),
            })
        }
        Cmd::Pr { id, pr } => {
            let pr = word("PR", pr)?;
            let label = format!("PR {pr}");
            transition(store, *id, &label, |id| Event::Pr { id, pr: pr.clone() })
        }
        Cmd::Describe { id, text } => transition(store, *id, "DESCRIBED", |id| Event::Described {
            id,
            text: text.clone(),
        }),
        Cmd::Context { id, text } => transition(store, *id, "CONTEXT", |id| Event::Context {
            id,
            text: text.clone(),
        }),
        Cmd::Detail { state, reason } => {
            let on = *state == DetailState::On;
            let now = crate::clock::now();
            store.transact_opt_at(&now, |b| {
                // Already in that state: nothing to write.
                Ok((b.detail != on).then(|| {
                    if on {
                        Event::DetailOn {
                            reason: reason.clone(),
                        }
                    } else {
                        Event::DetailOff {
                            reason: reason.clone(),
                        }
                    }
                }))
            })?;
            Ok(ok(
                format!("DETAIL {}", if on { "ON" } else { "OFF" }),
                None,
            ))
        }
        Cmd::Message { text, from } => store.transact(|b| {
            let m = b.alloc_m();
            let ev = Event::Message {
                m,
                text: text.clone(),
                from: from.clone(),
            };
            check(b, &ev)?;
            Ok((ev, ok(format!("{m} SENT"), None)))
        }),
        Cmd::Reply { m, text } => store.transact(|b| {
            let ev = Event::MessageReply {
                m: *m,
                text: text.clone(),
            };
            check(b, &ev)?;
            Ok((ev, ok(format!("{m} REPLIED"), None)))
        }),
        Cmd::About { text } => {
            let now = crate::clock::now();
            let text = text.trim();
            store.transact_opt_at(&now, |b| {
                let ev = Event::About {
                    text: text.to_string(),
                };
                check(b, &ev)?;
                // The same text again: nothing to write.
                Ok((b.about.as_deref() != Some(text)).then_some(ev))
            })?;
            Ok(ok("ABOUT SET".to_string(), None))
        }
        Cmd::Clean { reason } => store.transact(|b| {
            let next = b.current().number + 1;
            Ok((
                Event::Clean {
                    reason: reason.clone(),
                },
                ok(format!("plan {next} STARTED"), None),
            ))
        }),
        Cmd::Ask {
            args,
            pick,
            sure,
            options,
            why,
            priority,
        } => {
            let (task, text) = match args.as_slice() {
                [t] => (None, t),
                [k, t] => (Some(task_arg(k)?), t),
                _ => return usage("usage: estado ask [TASK] \"question\""),
            };
            if options.len() > MAX_OPTIONS {
                return usage(format!("{} options; at most 9 options", options.len()));
            }
            let stamp = crate::clock::stamp(&crate::clock::now());
            store.transact_many(|b| {
                let q = b.alloc_q();
                let mut evs = vec![Event::Ask {
                    q,
                    task,
                    text: text.clone(),
                }];
                if let (Some(p), Some(s)) = (pick, sure) {
                    evs.push(Event::Pick {
                        q,
                        sure: *s,
                        text: p.clone(),
                    });
                }
                for o in options {
                    evs.push(Event::QOption { q, text: o.clone() });
                }
                if let Some(w) = why {
                    evs.push(Event::Why { q, text: w.clone() });
                }
                if let Some(p) = priority {
                    evs.push(Event::Priority { q, p: *p });
                }
                let lines = checked_lines(b, &stamp, evs)?;
                Ok((lines, ok(q.to_string(), None)))
            })
        }
        Cmd::Answer { q, summary } => store.transact(|b| {
            let ev = Event::Answer {
                q: *q,
                summary: summary.clone(),
            };
            check(b, &ev)?;
            Ok((ev, ok(format!("{q} ANSWERED"), None)))
        }),
        Cmd::Retire { q, why } => store.transact(|b| {
            let ev = Event::Retire {
                q: *q,
                why: why.clone(),
            };
            check(b, &ev)?;
            Ok((ev, ok(format!("{q} RETIRED"), None)))
        }),
        Cmd::Recall { q, how, n } => {
            let now = crate::clock::now();
            store.transact_opt_at(&now, |b| {
                check(b, &Event::Recalled { q: *q, reply: None })?;
                let question = &b.current().questions[q];
                let pick = || {
                    question
                        .pick
                        .as_ref()
                        .map(|(_, p)| p.clone())
                        .ok_or_else(|| {
                            CmdError::Usage(format!("{q} has no pick to accept or reject"))
                        })
                };
                if n.is_some() && *how != Some(RecallHow::Option) {
                    return usage("a number goes only with option: estado recall Qn option N");
                }
                let reply = match how {
                    None => None,
                    Some(RecallHow::Accept) => Some((ReplyKind::Accept, pick()?)),
                    Some(RecallHow::Reject) => Some((ReplyKind::Reject, pick()?)),
                    Some(RecallHow::Option) => {
                        let i = n.unwrap_or(0) as usize;
                        let o = i
                            .checked_sub(1)
                            .and_then(|i| question.options.get(i))
                            .ok_or_else(|| {
                                CmdError::Usage(match question.options.len() {
                                    0 => format!("{q} has no options"),
                                    k => format!("{q} has {k} options; choose one from 1 to {k}"),
                                })
                            })?;
                        Some((ReplyKind::Choose, format!("{i}. {o}")))
                    }
                };
                let ev = Event::Recalled { q: *q, reply };
                check(b, &ev)?;
                // The same request already waits for delivery: nothing to write.
                let Event::Recalled { reply, .. } = &ev else {
                    unreachable!()
                };
                Ok((!(question.recall_pending && question.reply == *reply)).then_some(ev))
            })?;
            Ok(ok(format!("{q} RECALLED"), None))
        }
        Cmd::Decide { args, alts } => {
            let (text, lead) = match args.split_last() {
                Some((t, lead)) => (t, lead),
                None => return usage("usage: estado decide [QID] [TASK] \"decision\""),
            };
            let (q, task) = match lead {
                [] => (None, None),
                [x] => match x.parse::<QId>() {
                    Ok(q) => (Some(q), None),
                    Err(_) => (
                        None,
                        Some(
                            task_arg(x)
                                .or_else(|_| usage(format!("not a question or task id: {x:?}")))?,
                        ),
                    ),
                },
                [q, t] => (Some(word_to_q(q)?), Some(task_arg(t)?)),
                _ => return usage("usage: estado decide [QID] [TASK] \"decision\""),
            };
            let stamp = crate::clock::stamp(&crate::clock::now());
            store.transact_many(|b| {
                let d: DId = b.alloc_d();
                let mut evs = vec![Event::Decide {
                    d,
                    q,
                    task,
                    text: text.clone(),
                }];
                evs.extend(
                    alts.iter()
                        .map(|a| Event::DecisionAlt { d, text: a.clone() }),
                );
                let lines = checked_lines(b, &stamp, evs)?;
                Ok((lines, ok(d.to_string(), None)))
            })
        }
        other => usage(format!("estado: {other:?} is not a write verb")),
    }
}

/// Render `evs` as log lines, each checked against the board with the lines before it
/// applied, so one write can add an event and the details that refer to it.
fn checked_lines(b: &Board, stamp: &str, evs: Vec<Event>) -> Result<Vec<String>, CmdError> {
    let mut board = b.clone();
    let mut lines = Vec::new();
    for ev in evs {
        check(&board, &ev)?;
        let line = crate::format::render_entry(stamp, ev.name(), &ev.args());
        board.push(&crate::format::parse_line(&line));
        lines.push(line);
    }
    Ok(lines)
}

/// Shared shape of the task verbs: validate the event, warn on odd
/// transitions, write it and print `<id> <label>`.
fn transition(
    store: &Store,
    id: TaskId,
    label: &str,
    make: impl FnOnce(TaskId) -> Event,
) -> Result<Outcome, CmdError> {
    store.transact(|b: &Board| {
        let ev = make(id);
        let w = check(b, &ev)?;
        Ok((ev, ok(format!("{id} {label}"), w)))
    })
}
