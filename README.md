# estado

estado records what an AI coding agent is doing: plans, tasks, questions and decisions.
It writes an append-only log (`.estado/log`) in your project, and shows it in a terminal viewer.

## Install

```
cargo install --path .
estado install --dry-run    # show what would change
estado install              # do it
```

`estado install` sets up the Claude Code, Codex and Antigravity (Gemini) integrations:
the skill files, hooks and an always-on instruction. It edits files under `~/.claude`,
`~/.codex`, `~/.agents` and `~/.gemini`, and first backs up what it touches to
`~/.estado/backups/<stamp>`. Pick one tool with `--claude`, `--codex` or `--antigravity`.

Needs Rust 1.89 or newer.

## Use

Run `estado init` in a project folder. After that the agent logs its own work through the
skill. You can also run the commands yourself. `add`, `ask` and `decide` print the new id.

```
estado init                               start the log in the current folder
estado add "title"                        new task            -> 9
estado add 9 "title"                      new subtask of 9    -> 9.1
estado start 9.1
estado progress 9.1 40 "what happened" ["why it is slow"]
estado stall 9.1 Q3                       waiting on question Q3 (or a free-text reason)
estado resume 9.1 ["msg"]
estado done 9.1 ["result"]
estado fail 9.1 "reason"
estado cancel 9.1 "reason"
estado rename 9.1 "new title"
estado delete 9.1 ["reason"]              created by mistake (hidden)
estado ask [9.2] "question"               -> Q3
estado answer Q3 "summary of the answer"
estado retire Q3 "why it no longer matters"
estado decide [Q3] [9.1] "decision, and why"   -> D2
estado committed 9.1 [sha]                default: HEAD
estado pushed 9.1 [remote/branch]         default: upstream of the current branch
estado pr 9.1 42
estado no-commit 9.1 ["why"]              this work needs no commit
estado clean "reason"                     archive the plan and start fresh
estado import FILE "how it was reconstructed"
estado status [--full]                    text summary
estado recall Q3                          what a viewer click does: ask Q3 again in the agent's chat
estado wait                               background only: delivers recalled questions (Claude Code)
```

`-C PATH` (before the command) targets a project from another folder.

## Viewer

`estado` with no command opens the viewer for the current project. `estado all` opens it on
the list of all registered projects.

| Key | Action |
| --- | --- |
| `j` / `k`, arrows, mouse wheel | select the previous or next question or task (scrolls the timeline) |
| `Enter`, click | on an open question: ask it again in the agent's chat (shown as 💬 until delivered); on a task: open its card (times, progress, questions, decisions, delivery, history; `j`/`k` scroll, `Esc` goes back to where you were). A click counts when the button is released on the line it went down on, so a drag does not send anything |
| `Enter` | on the plans and projects screens: open the selected plan or project (no click there) |
| `Esc` | go back |
| `t` | timeline |
| `p` | past plans |
| `a` | all projects |
| `f` | forget a missing project (on the all-projects screen) |
| `q`, Ctrl-C | quit |

While the viewer runs it captures the mouse, so selecting terminal text needs Option held
(macOS) or Shift held (most Linux terminals). It restores the terminal on quit, on a
panic, and on SIGTERM or SIGHUP. If it is killed with SIGKILL the terminal can stay in
mouse mode (escape codes appear when you move the mouse): run `reset`.

### Asking a question again

Clicking an open question records a recall in the log; the agent then asks it again in its
chat, and answers go through `estado answer` as usual.

- **Claude Code:** the session-start hook tells the agent to keep `estado wait` running in the
  background, so the question arrives within about a second, even while the agent is idle.
  One waiter per session; `/clear` starts a fresh one. If the session is gone, the next
  prompt or session start delivers it.
- **Codex and Antigravity:** there is no background waiter yet. The question arrives with
  your next message (the prompt hook), and the viewer says it is queued, not sent.

Status icons: ⬜ defined, 🔄 in progress, ⏳ stalled, ✅ done, ❌ failed, 🚫 cancelled.

## Uninstall

```
estado uninstall --dry-run
estado uninstall
```

It removes only what `estado install` added, and takes the same `--claude`, `--codex` and
`--antigravity` flags. Your project logs are not touched.

The hooks call the binary by its absolute path: run `estado uninstall` before removing the binary,
and re-run `estado install` if the binary moves.

## Manual steps

- Codex: hooks run only after you trust them. Open `/hooks` in Codex and trust the estado
  hooks (again after they change).
- Antigravity: the installer allows `estado` for the CLI. For the App and IDE, allow the
  command `estado` once in Settings > General > Global Permissions (or Settings > Projects).

## Log format

See [skill/estado/references/format.md](skill/estado/references/format.md).
