# Agent support research (2026-12-10)

Sources: learn.chatgpt.com/docs (Codex), antigravity.google/docs, code.claude.com/docs.

## Codex
- Skills: project `.agents/skills` (cwd up to repo root), user `~/.agents/skills`, admin `/etc/codex/skills`. name+description required. Skill path shown to model. Symlinks followed.
- Always-on: `~/.codex/AGENTS.override.md` or `~/.codex/AGENTS.md`, then AGENTS(.override).md per folder root→cwd. 32 KiB cap.
- Hooks: `~/.codex/hooks.json`, `.codex/hooks.json` (trusted projects), or `[hooks]` in config.toml. Claude-style JSON. SessionStart (matcher startup|resume) stdout/additionalContext injected; UserPromptSubmit, SubagentStart too; Pre/PostToolUse accept additionalContext. Stop: `{"decision":"block","reason":…}` or exit 2 to continue. Needs one-time trust in /hooks (again after edits).
- Allowlist: `~/.codex/rules/default.rules`: `prefix_rule(pattern=["estado"], decision="allow")` (experimental; only for outside-sandbox). Default Auto mode runs in-workspace, no-network commands without asking.
- Subagents: yes, parallel; inherit sandbox/approvals/skills. Hooks report parent session_id.
- Sandbox: `<root>/.agents`, `.codex`, `.git` read-only. No network by default.

## Antigravity (App, CLI `agy`, IDE)
- Skills: workspace `.agents/skills/` (+ parents to repo root; legacy `.agent/skills`). Global `~/.gemini/config/skills/` (IDE legacy `~/.gemini/antigravity/skills/`, CLI also `~/.gemini/skills/`). NOT `~/.agents/skills`. description required, name optional.
- Always-on: AGENTS.md / GEMINI.md in workspace + parents, `.agents/AGENTS.md`; global `~/.gemini/{,config/}AGENTS.md|GEMINI.md`; rules `.agents/rules/*.md`, `~/.gemini/config/rules/*.md` with frontmatter `trigger: always_on` (invalid trigger = silently dropped). 24 KB/file, 20k tokens total.
- Hooks: `.agents/hooks.json` or `~/.gemini/config/hooks.json`. Shape: `{"hook-name":{"SessionStart":[{"type":"command","command":"…"}]}}`. Events: SessionStart, PreToolUse, PostToolUse, PreInvocation, PostInvocation, Stop. Inject via stdout `{"injectSteps":[{"systemMessage":{"systemMessage":"…"}}]}` (SessionStart, Pre/PostInvocation). Stop continue: `{"decision":"continue","reason":…}`, guard `continuationActive`. Hook `cwd` input = agent folder; use absolute paths.
- Allowlist: `command(estado)` prefix rule. CLI: `~/.gemini/antigravity-cli/settings.json` → `"permissions":{"allow":["command(estado)"]}`. App/IDE via Settings UI.
- Subagents: yes; workspace `inherit` | `branch` (git worktree) | `share`.

## Claude Code
- Skills: `~/.claude/skills`, `.claude/skills` only. `${CLAUDE_SKILL_DIR}`.
- additionalContext: SessionStart, SubagentStart, UserPromptSubmit, PreToolUse, PostToolUse, Stop, SubagentStop, … Plain stdout only for SessionStart/UserPromptSubmit.
- Stop/SubagentStop continue: `decision:"block"` + reason, or exit 2. Guard `stop_hook_active`.

## Cross-tool
- agentskills.io: `.agents/skills/` and `~/.agents/skills/` emerging shared convention. Plan: one copy in `~/.agents/skills/estado`, symlink into `~/.claude/skills/` and `~/.gemini/config/skills/` (Antigravity symlink support unconfirmed).

## Gotchas that shape the design
1. Allow rules match the first word → `estado` must be a real command on PATH, called bare with literal args (no `$(...)`, pipes, redirection).
2. Log must not live in `.agents/`, `.codex/`, `.git/` (read-only in Codex sandbox). `.estado/` at repo root is fine.
3. Must work offline.
4. Worktree subagents (Antigravity `branch`, Claude worktrees) would write to a different checkout → resolve log path to the main worktree via `git rev-parse --git-common-dir`.
5. Three different hooks.json shapes → installer writes each.
