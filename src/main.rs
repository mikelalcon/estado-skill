use clap::Parser;
use estado::cli::{Cli, Cmd};
use estado::install::{self, Target};
use estado::store::{CmdError, Store};
use estado::tui::project::Start;
use estado::{clock, commands, git, hook, import, project, registry, status, tui};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("estado: {e}");
            ExitCode::from(e.exit_code() as u8)
        }
    }
}

fn run(cli: &Cli) -> Result<(), CmdError> {
    if let Some(Cmd::Hook { agent, event }) = &cli.cmd {
        run_hook(agent, event);
        return Ok(());
    }
    let cwd = std::env::current_dir()
        .map_err(|e| CmdError::Io(format!("cannot read current folder: {e}")))?;
    let cmd = match &cli.cmd {
        Some(Cmd::Init { path }) => {
            let target = path.clone().or_else(|| cli.project.clone()).unwrap_or(cwd);
            return init(&target);
        }
        Some(Cmd::All) => return all(),
        Some(Cmd::Install(a)) => return install_cmd(*a, true),
        Some(Cmd::Uninstall(a)) => return install_cmd(*a, false),
        Some(c @ Cmd::Hook { .. }) => {
            let verb = format!("{c:?}");
            let verb = verb.split([' ', '(']).next().unwrap_or("").to_lowercase();
            return Err(CmdError::Usage(format!("{verb} is not implemented yet")));
        }
        None => return viewer(cli, &cwd),
        Some(c) => c,
    };
    let home = registry::home();
    let start = cli.project.clone().unwrap_or_else(|| cwd.clone());
    let root = project::find_root(&start, home.as_deref()).ok_or_else(|| {
        CmdError::Usage("no estado project here — run `estado init` first".into())
    })?;
    if let Cmd::Status { full } = cmd {
        return print_status(&root, *full, home);
    }
    if let Cmd::Import { file, note } = cmd {
        let text = std::fs::read_to_string(file)
            .map_err(|e| CmdError::Io(format!("cannot read {}: {e}", file.display())))?;
        let note = note.as_deref().unwrap_or(import::DEFAULT_NOTE);
        let out = import::import(&Store::new(root), &text, note, &clock::now())?;
        println!("{}", out.stdout);
        if let Some(w) = out.warning {
            eprintln!("warning: {w}");
        }
        return Ok(());
    }
    let out = commands::run_write(&Store::new(root), cmd, &cwd)?;
    println!("{}", out.stdout);
    if let Some(w) = out.warning {
        eprintln!("warning: {w}");
    }
    Ok(())
}

fn print_status(root: &Path, full: bool, home: Option<PathBuf>) -> Result<(), CmdError> {
    let opts = status::StatusOpts {
        full,
        now: clock::now().timestamp(),
        home,
        git_repo: git::is_repo(root),
    };
    let board = Store::new(root.to_path_buf()).board()?;
    print!("{}", status::render(&board, &project::name(root), &opts));
    Ok(())
}

/// No verb: the viewer on a terminal, `estado status` otherwise.
fn viewer(cli: &Cli, cwd: &Path) -> Result<(), CmdError> {
    let home = registry::home();
    let start = cli.project.clone().unwrap_or_else(|| cwd.to_path_buf());
    let root = project::find_root(&start, home.as_deref());
    if !std::io::stdout().is_terminal() {
        let root = root.ok_or_else(|| {
            CmdError::Usage("no estado project here — run `estado init` first".into())
        })?;
        return print_status(&root, false, home);
    }
    let start = match root {
        Some(r) => Start::Project(r),
        None => Start::All,
    };
    tui::project::run(start).map_err(|e| CmdError::Io(format!("viewer: {e}")))
}

/// `estado all`: the all projects screen. Needs a terminal.
fn all() -> Result<(), CmdError> {
    if !std::io::stdout().is_terminal() {
        return Err(CmdError::Usage(
            "estado all needs a terminal (try `estado status` inside a project)".into(),
        ));
    }
    tui::project::run(Start::All).map_err(|e| CmdError::Io(format!("viewer: {e}")))
}

fn init(target: &Path) -> Result<(), CmdError> {
    let home = registry::home();
    if let Some(h) = &home
        && let (Ok(a), Ok(b)) = (std::fs::canonicalize(target), std::fs::canonicalize(h))
        && a == b
    {
        return Err(CmdError::Usage(
            "refusing to init in your home folder (~/.estado is estado's global state)".into(),
        ));
    }
    let root: PathBuf = project::init(target).map_err(|e| {
        CmdError::Io(format!(
            "cannot create {}/{}: {e}",
            target.display(),
            project::DIR
        ))
    })?;
    println!("estado: initialized {}", root.display());
    let reg = match &home {
        Some(h) => registry::add(h, &root)
            .map(|_| ())
            .map_err(|e| e.to_string()),
        None => Err("HOME is not set".into()),
    };
    if let Err(e) = reg {
        eprintln!("warning: could not register project: {e}");
    }
    Ok(())
}

/// Never fails: unknown names, bad input, panics and I/O errors all end silently.
fn run_hook(agent: &str, event: &str) {
    use std::io::{Read, Write};
    let (Ok(agent), Ok(event)) = (
        agent.parse::<hook::Agent>(),
        event.parse::<hook::HookEvent>(),
    ) else {
        return;
    };
    let mut raw = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut raw);
    let stdin = String::from_utf8_lossy(&raw).into_owned();
    let out = std::panic::catch_unwind(|| {
        let cwd = std::env::current_dir().unwrap_or_default();
        let input = hook::parse_input(&stdin, &cwd);
        hook::run(
            agent,
            event,
            &input,
            registry::home().as_deref(),
            &clock::now(),
        )
    });
    if let Ok(Some(text)) = out {
        let mut so = std::io::stdout();
        let _ = so.write_all(text.as_bytes());
        let _ = so.flush();
    }
}

/// `estado install` / `uninstall`. Codex and Antigravity are not supported until Task 14.
fn install_cmd(a: estado::cli::InstallArgs, installing: bool) -> Result<(), CmdError> {
    let home = registry::home().ok_or_else(|| CmdError::Usage("HOME is not set".into()))?;
    let mut targets = Vec::new();
    if a.claude {
        targets.push(Target::Claude);
    }
    if a.codex {
        targets.push(Target::Codex);
    }
    if a.antigravity {
        targets.push(Target::Antigravity);
    }
    if targets.is_empty() {
        targets = install::detect(&home);
    }
    if targets.is_empty() {
        return Err(CmdError::Usage(
            "no agents found (~/.claude, ~/.codex, ~/.gemini); name one with --claude".into(),
        ));
    }
    let exe = std::env::current_exe()
        .map_err(|e| CmdError::Io(format!("cannot find the estado binary: {e}")))?;
    let stamp = clock::now().strftime("%Y%m%d-%H%M%S").to_string();
    let mut failed = false;
    for t in targets {
        let ops = if installing {
            install::install_ops(t, &home, &exe)
        } else {
            install::uninstall_ops(t, &home)
        };
        if ops.is_empty() {
            println!("{}: not supported yet; skipped", t.name());
            continue;
        }
        println!("{}:", t.name());
        let report = install::apply(&ops, &home, &stamp, a.dry_run)?;
        for m in &report.messages {
            println!("{m}");
        }
        for e in &report.errors {
            eprintln!("estado: {e}");
        }
        failed |= report.failed;
    }
    if failed {
        return Err(CmdError::Io("some targets were skipped".into()));
    }
    Ok(())
}
