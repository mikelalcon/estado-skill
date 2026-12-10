use crate::event::Event;
use crate::format::{HEADER, LogLine, parse_all, render_entry};
use crate::replay::{Board, replay};
use jiff::ZonedDateTime;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum CmdError {
    Usage(String),
    Io(String),
}

impl CmdError {
    pub fn exit_code(&self) -> i32 {
        match self {
            CmdError::Usage(_) => 2,
            CmdError::Io(_) => 3,
        }
    }
}

impl std::fmt::Display for CmdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CmdError::Usage(m) | CmdError::Io(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for CmdError {}

pub struct Store {
    pub root: PathBuf,
}

impl Store {
    pub fn new(root: PathBuf) -> Store {
        Store { root }
    }

    pub fn log_path(&self) -> PathBuf {
        self.root.join(crate::project::DIR).join("log")
    }

    fn lock_path(&self) -> PathBuf {
        self.root.join(crate::project::DIR).join("lock")
    }

    pub fn read(&self) -> Result<Vec<LogLine>, CmdError> {
        let p = self.log_path();
        match fs::read_to_string(&p) {
            Ok(t) => Ok(parse_all(&t)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(CmdError::Io(format!("cannot read {}: {e}", p.display()))),
        }
    }

    pub fn board(&self) -> Result<Board, CmdError> {
        Ok(replay(&self.read()?))
    }

    pub fn transact<T>(
        &self,
        f: impl FnOnce(&Board) -> Result<(Event, T), CmdError>,
    ) -> Result<T, CmdError> {
        self.transact_at(&crate::clock::now(), f)
    }

    pub fn transact_at<T>(
        &self,
        now: &ZonedDateTime,
        f: impl FnOnce(&Board) -> Result<(Event, T), CmdError>,
    ) -> Result<T, CmdError> {
        let stamp = crate::clock::stamp(now);
        self.transact_many(|board| {
            let (ev, out) = f(board)?;
            Ok((vec![render_entry(&stamp, ev.name(), &ev.args())], out))
        })
    }

    /// Like `transact_at`, but `f` may return `None` to skip: nothing is written.
    pub fn transact_opt_at(
        &self,
        now: &ZonedDateTime,
        f: impl FnOnce(&Board) -> Result<Option<Event>, CmdError>,
    ) -> Result<bool, CmdError> {
        let stamp = crate::clock::stamp(now);
        self.transact_many(|board| {
            Ok(match f(board)? {
                Some(ev) => (vec![render_entry(&stamp, ev.name(), &ev.args())], true),
                None => (Vec::new(), false),
            })
        })
    }

    /// Under the lock, let `f` look at the board and return already-rendered
    /// lines; all of them are appended in ONE write.
    pub fn transact_many<T>(
        &self,
        f: impl FnOnce(&Board) -> Result<(Vec<String>, T), CmdError>,
    ) -> Result<T, CmdError> {
        let lock = self.lock()?;
        let board = self.board()?;
        let (lines, out) = f(&board)?;
        if lines.is_empty() {
            return Ok(out);
        }
        let p = self.log_path();
        let io = |e: std::io::Error| CmdError::Io(format!("cannot write {}: {e}", p.display()));
        let existed = p.exists();
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(&p)
            .map_err(io)?;
        let mut data = String::new();
        if !existed || file.metadata().map_err(io)?.len() == 0 {
            data.push_str(HEADER);
            data.push('\n');
        }
        for line in &lines {
            data.push_str(line);
            data.push('\n');
        }
        file.write_all(data.as_bytes()).map_err(io)?;
        drop(lock);
        Ok(out)
    }

    fn lock(&self) -> Result<File, CmdError> {
        let p = self.lock_path();
        let io = |e: std::io::Error| CmdError::Io(format!("cannot lock {}: {e}", p.display()));
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&p)
            .map_err(io)?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) => {
                    if start.elapsed() >= Duration::from_secs(5) {
                        return Err(CmdError::Io("log is locked".into()));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(TryLockError::Error(e)) => return Err(io(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transact_appends_one_stamped_line() {
        let d = tempfile::tempdir().unwrap();
        let root = crate::project::init(d.path()).unwrap();
        let store = Store::new(root);
        let now: ZonedDateTime = "2026-12-10T15:12:03+00:00[UTC]".parse().unwrap();
        store
            .transact_at(&now, |b| {
                Ok((
                    Event::NewTask {
                        id: b.alloc_task(None),
                        title: "x".into(),
                    },
                    (),
                ))
            })
            .unwrap();
        let text = std::fs::read_to_string(store.log_path()).unwrap();
        assert_eq!(
            text.lines().last().unwrap(),
            "2026-12-10T15:12:03+00:00 NEW_TASK 1 \"x\""
        );
        assert_eq!(text.lines().count(), 2);
        assert_eq!(store.read().unwrap().len(), 2);
    }

    #[test]
    fn closure_error_writes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let store = Store::new(crate::project::init(d.path()).unwrap());
        let now: ZonedDateTime = "2026-12-10T15:12:03+00:00[UTC]".parse().unwrap();
        let r: Result<(), _> = store.transact_at(&now, |_| Err(CmdError::Usage("no".into())));
        assert_eq!(r.unwrap_err().exit_code(), 2);
        assert_eq!(
            std::fs::read_to_string(store.log_path()).unwrap(),
            "# estado log v1\n"
        );
    }
}
