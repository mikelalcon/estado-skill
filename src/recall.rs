//! Delivery of questions the user recalled from the viewer: `estado wait` and the hooks.

use std::time::{Duration, SystemTime};

use jiff::ZonedDateTime;

use crate::event::Event;
use crate::format::render_entry;
use crate::store::{CmdError, Store};

/// What `wait` ended with.
#[derive(Debug, PartialEq, Eq)]
pub enum Waited {
    /// A recall was delivered: one instruction line per question.
    Delivered(Vec<String>),
    /// Another live waiter already serves this agent session.
    AlreadyRunning,
    /// The agent that started us is gone; nothing was delivered.
    Orphaned,
}

/// Printed after the delivered questions, where the agent acts on them.
pub const RESTART: &str = "First start `estado wait` in the background again, then ask.";

pub const ALREADY_RUNNING: &str =
    "estado wait is already running for this session; leave it running and don't start another.";

/// The log lines and instruction lines for every pending recall, in id order.
pub fn plan_delivery(board: &crate::replay::Board, stamp: &str) -> (Vec<String>, Vec<String>) {
    let plan = board.current();
    let mut lines = Vec::new();
    let mut out = Vec::new();
    for q in plan.pending_recalls() {
        let ev = Event::Delivered { q: q.q };
        lines.push(render_entry(stamp, ev.name(), &ev.args()));
        let mut s = format!(
            "The user clicked {} in the estado viewer. Ask it again now, in plain words, and wait for the answer: {}: \"{}\"",
            q.q, q.q, q.text
        );
        if let Some(t) = q.task
            && let Some(task) = plan.tasks.get(&t)
        {
            s.push_str(&format!(" (task {t} \"{}\")", task.title));
        }
        out.push(s);
    }
    (lines, out)
}

/// Under the lock, append one `QUESTION_DELIVERED` per pending recall and
/// return one instruction line per question. Nothing pending: nothing written,
/// and the lock is not even taken.
pub fn deliver(store: &Store) -> Result<Vec<String>, CmdError> {
    deliver_at(store, &crate::clock::now())
}

pub fn deliver_at(store: &Store, now: &ZonedDateTime) -> Result<Vec<String>, CmdError> {
    // Lock-free look first: the common answer is "nothing to deliver".
    if store.board()?.current().pending_recalls().is_empty() {
        return Ok(Vec::new());
    }
    let stamp = crate::clock::stamp(now);
    store.transact_many(|board| Ok(plan_delivery(board, &stamp)))
}

type Stamp = Option<(u64, SystemTime)>;

fn look(store: &Store) -> Stamp {
    std::fs::metadata(store.log_path())
        .ok()
        .map(|m| (m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
}

/// `.estado/wait/`: one file per agent process, holding its waiter's pid.
fn wait_dir(store: &Store) -> std::path::PathBuf {
    store.root.join(crate::project::DIR).join("wait")
}

/// The registered waiter of this agent process, if it is still running.
fn live_waiter(dir: &std::path::Path, agent: u32) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(dir.join(agent.to_string()))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    (pid != std::process::id() && crate::proc::alive(pid)).then_some(pid)
}

/// Stop the waiter registered for `agent` (the session-start hook does this
/// after `/clear`, so the new conversation starts a fresh one).
pub fn stop_waiter(store: &Store, agent: u32) {
    let dir = wait_dir(store);
    if let Some(pid) = live_waiter(&dir, agent) {
        crate::proc::terminate(pid);
    }
    let _ = std::fs::remove_file(dir.join(agent.to_string()));
}

/// The registration of the running waiter; removed when it exits.
struct Registration(std::path::PathBuf);

impl Drop for Registration {
    fn drop(&mut self) {
        let mine = std::fs::read_to_string(&self.0)
            .is_ok_and(|t| t.trim() == std::process::id().to_string());
        if mine {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

enum Registered {
    Mine(Option<Registration>),
    Taken,
}

fn register(store: &Store, agent: u32) -> Registered {
    let dir = wait_dir(store);
    let path = dir.join(agent.to_string());
    if std::fs::create_dir_all(&dir).is_err() {
        // Read-only project: serve without a registration rather than not at all.
        return Registered::Mine(None);
    }
    for _ in 0..2 {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut f) => {
                use std::io::Write;
                let _ = write!(f, "{}", std::process::id());
                return Registered::Mine(Some(Registration(path)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if live_waiter(&dir, agent).is_some() {
                    return Registered::Taken;
                }
                // Stale (dead pid) or unreadable: replace it.
                let _ = std::fs::remove_file(&path);
            }
            Err(_) => return Registered::Mine(None),
        }
    }
    Registered::Taken
}

/// Block until a recall is delivered, the agent that started us is gone, or
/// another waiter already serves this agent session.
pub fn wait(store: &Store, poll: Duration) -> Result<Waited, CmdError> {
    let parent = crate::proc::parent();
    let agent = crate::proc::agent_pid();
    let reg = match register(store, agent) {
        Registered::Taken => return Ok(Waited::AlreadyRunning),
        Registered::Mine(r) => r,
    };
    // Orphaned: the parent changed or died, or the agent above it is gone.
    // (Under Claude Code the parent is a shell wrapper that outlives the
    // agent, so the parent pid alone never changes.)
    let out = wait_with(store, poll, || {
        parent <= 1
            || crate::proc::parent() != parent
            || !crate::proc::alive(parent)
            || !crate::proc::alive(agent)
    })?;
    drop(reg);
    Ok(if out.is_empty() {
        Waited::Orphaned
    } else {
        Waited::Delivered(out)
    })
}

pub fn wait_with(
    store: &Store,
    poll: Duration,
    orphaned: impl Fn() -> bool,
) -> Result<Vec<String>, CmdError> {
    // An already-orphaned waiter must not take a recall nobody will read.
    if orphaned() {
        return Ok(Vec::new());
    }
    // Look before delivering: an append that lands in between is then seen as
    // a change, not swallowed into `seen`.
    let mut seen = look(store);
    let first = deliver(store)?;
    if !first.is_empty() {
        return Ok(first);
    }
    loop {
        std::thread::sleep(poll);
        if orphaned() {
            return Ok(Vec::new());
        }
        let now = look(store);
        if now != seen {
            let lines = deliver(store)?;
            if !lines.is_empty() {
                return Ok(lines);
            }
            seen = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn setup() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let store = Store::new(crate::project::init(d.path()).unwrap());
        for ev in [
            Event::NewTask {
                id: store.board().unwrap().alloc_task(None),
                title: "Region index".into(),
            },
            Event::Ask {
                q: crate::ids::QId(1),
                task: Some("1".parse().unwrap()),
                text: "zstd or lz4?".into(),
            },
            Event::Ask {
                q: crate::ids::QId(2),
                task: None,
                text: "ship it?".into(),
            },
        ] {
            store.transact(|_| Ok((ev, ()))).unwrap();
        }
        (d, store)
    }

    fn recall(store: &Store, n: u32) {
        store
            .transact(|_| {
                Ok((
                    Event::Recalled {
                        q: crate::ids::QId(n),
                    },
                    (),
                ))
            })
            .unwrap();
    }

    #[test]
    fn nothing_pending_writes_nothing() {
        let (_d, store) = setup();
        let before = std::fs::read(store.log_path()).unwrap();
        assert!(deliver(&store).unwrap().is_empty());
        assert_eq!(std::fs::read(store.log_path()).unwrap(), before);
    }

    #[test]
    fn two_pending_deliver_once_in_id_order() {
        let (_d, store) = setup();
        recall(&store, 2);
        recall(&store, 1);
        let lines = deliver(&store).unwrap();
        assert_eq!(
            lines,
            vec![
                "The user clicked Q1 in the estado viewer. Ask it again now, in plain words, and wait for the answer: Q1: \"zstd or lz4?\" (task 1 \"Region index\")".to_string(),
                "The user clicked Q2 in the estado viewer. Ask it again now, in plain words, and wait for the answer: Q2: \"ship it?\"".to_string(),
            ]
        );
        let text = std::fs::read_to_string(store.log_path()).unwrap();
        assert_eq!(text.matches("QUESTION_DELIVERED").count(), 2);
        assert!(deliver(&store).unwrap().is_empty());
    }

    #[test]
    fn wait_returns_empty_when_orphaned_without_spinning() {
        let (_d, store) = setup();
        let calls = Cell::new(0);
        let out = wait_with(&store, Duration::from_millis(5), || {
            calls.set(calls.get() + 1);
            calls.get() >= 3
        })
        .unwrap();
        assert!(out.is_empty());
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn a_waiter_that_starts_orphaned_delivers_nothing() {
        let (_d, store) = setup();
        recall(&store, 1);
        let before = std::fs::read(store.log_path()).unwrap();
        let out = wait_with(&store, Duration::from_millis(5), || true).unwrap();
        assert!(out.is_empty());
        assert_eq!(std::fs::read(store.log_path()).unwrap(), before);
    }

    #[test]
    fn wait_delivers_a_recall_that_is_already_pending() {
        let (_d, store) = setup();
        recall(&store, 1);
        let out = wait_with(&store, Duration::from_millis(5), || false).unwrap();
        assert_eq!(out.len(), 1);
    }
}
