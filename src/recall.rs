//! Delivery of questions the user recalled from the viewer: `estado wait` and the hooks.

use std::time::{Duration, SystemTime};

use jiff::ZonedDateTime;

use crate::event::Event;
use crate::format::render_entry;
use crate::store::{CmdError, Store};

/// Under the lock, append one `QUESTION_DELIVERED` per pending recall and
/// return one instruction line per question. Nothing pending: nothing written.
pub fn deliver(store: &Store) -> Result<Vec<String>, CmdError> {
    deliver_at(store, &crate::clock::now())
}

pub fn deliver_at(store: &Store, now: &ZonedDateTime) -> Result<Vec<String>, CmdError> {
    let stamp = crate::clock::stamp(now);
    store.transact_many(|board| {
        let plan = board.current();
        let mut lines = Vec::new();
        let mut out = Vec::new();
        for q in plan.pending_recalls() {
            let ev = Event::Delivered { q: q.q };
            lines.push(render_entry(&stamp, ev.name(), &ev.args()));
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
        Ok((lines, out))
    })
}

type Stamp = Option<(u64, SystemTime)>;

fn look(store: &Store) -> Stamp {
    std::fs::metadata(store.log_path())
        .ok()
        .map(|m| (m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
}

/// Block until a recall is delivered; `Ok(vec![])` when the parent process is gone.
pub fn wait(store: &Store, poll: Duration) -> Result<Vec<String>, CmdError> {
    wait_with(store, poll, || std::os::unix::process::parent_id() == 1)
}

pub fn wait_with(
    store: &Store,
    poll: Duration,
    orphaned: impl Fn() -> bool,
) -> Result<Vec<String>, CmdError> {
    let mut seen = look(store);
    let first = deliver(store)?;
    if !first.is_empty() {
        return Ok(first);
    }
    // Our own (empty) delivery wrote nothing, so `seen` is still current.
    loop {
        if orphaned() {
            return Ok(Vec::new());
        }
        std::thread::sleep(poll);
        if look(store) != seen {
            let lines = deliver(store)?;
            if !lines.is_empty() {
                return Ok(lines);
            }
            seen = look(store);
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
    fn wait_delivers_a_recall_that_is_already_pending() {
        let (_d, store) = setup();
        recall(&store, 1);
        let out = wait_with(&store, Duration::from_millis(5), || false).unwrap();
        assert_eq!(out.len(), 1);
    }
}
