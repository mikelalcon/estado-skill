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

## Install formats, confirmed 2026-12-10

Fetched from the official docs on 2026-12-10. Codex pages: developers.openai.com/codex/* redirects (308) to learn.chatgpt.com/docs/*.

### Codex
- Skills (https://learn.chatgpt.com/docs/build-skills.md): user scope `$HOME/.agents/skills`; `SKILL.md` must include `name` and `description`.
- Always-on: `~/.codex/AGENTS.md` (from the earlier research; not re-fetched).
- Hooks (https://learn.chatgpt.com/docs/hooks.md): `~/.codex/hooks.json`; three levels: event -> matcher group -> handlers. `matcher` is a regex string; `"*"`, `""` or omitted matches all; `UserPromptSubmit` and `Stop` ignore it. SessionStart/UserPromptSubmit: "Plain text on stdout is added as extra developer context", or JSON `hookSpecificOutput.additionalContext`. Stop: JSON `{"decision":"block","reason":...}`; "decision: block doesn't reject the turn", the reason becomes a new continuation prompt. "Codex won't run a non-managed hook until you trust its exact definition"; trust is by hash, review with `/hooks` in the CLI; changed hooks need trusting again. Shape written by the installer:
  ```json
  {"hooks":{"SessionStart":[{"matcher":"startup|resume","hooks":[{"type":"command","command":"/path/estado hook codex session-start"}]}],
            "UserPromptSubmit":[{"hooks":[{"type":"command","command":"/path/estado hook codex prompt"}]}],
            "Stop":[{"hooks":[{"type":"command","command":"/path/estado hook codex stop"}]}]}}
  ```
  Top-level `hooks` wrapper (the docs example also has an optional top-level `"description"`). Matches `src/hook.rs` output (`hookSpecificOutput.additionalContext`, Stop `block`).
- Rules (https://learn.chatgpt.com/docs/agent-configuration/rules.md): "Create a `.rules` file under a `rules/` folder next to an active config layer (for example, `~/.codex/rules/default.rules`)". `prefix_rule(pattern=["gh","pr","view"], decision="prompt", ...)`; `pattern` required non-empty list; `decision` defaults to `allow` ("Run the command outside the sandbox without prompting"), also `prompt`, `forbidden`. The installer owns its own file `~/.codex/rules/estado.rules`: `prefix_rule(pattern=["estado"], decision="allow")`.

### Antigravity
- Skills (https://antigravity.google/docs/skills): global `~/.gemini/config/skills/<skill-folder>/` (App, CLI, IDE); legacy IDE `~/.gemini/antigravity/skills/`; CLI also reads `~/.gemini/antigravity-cli/skills/`, `~/.gemini/skills/`. Frontmatter: `description` required, `name` optional.
- Rules (https://antigravity.google/docs/rules): `~/.gemini/config/rules/*.md`, YAML frontmatter required; `trigger: always_on | model_decision | glob | manual`; always_on: "injects the full content into the system prompt on every turn".
- Hooks (https://antigravity.google/docs/hooks): `~/.gemini/config/hooks.json` (global) or `.agents/hooks.json`. Named wrapper: `{"<hook-name>":{"<Event>":[...]}}`, optional `"enabled"` per name. Events: SessionStart, PreToolUse, PostToolUse, PreInvocation, PostInvocation, Stop. Docs show BOTH entry shapes: matcher group `{"matcher":"...","hooks":[{"type":"command","command":"...","timeout":10}]}` and flat `{"type":"command","command":"..."}` (their SessionStart and PreInvocation examples are flat). The installer writes the flat form (as in the brief) and uninstall/replace recognizes both. Output: `{"injectSteps":[{"systemMessage":{"systemMessage":"..."}}]}` (SessionStart, PreInvocation); Stop: `{"decision":"continue","reason":"..."}`, input `continuationActive`. Matches `src/hook.rs`.
- Permissions (https://antigravity.google/docs/permissions): CLI global settings `~/.gemini/antigravity-cli/settings.json`; `"permissions":{"allow":[],"deny":[],"ask":[]}` of `action(target)` strings; `command(git)` prefix, `command(regex:...)`, `command(*)`. The docs give no file for the App/IDE allow list; only Settings > General > Global Permissions > Permission Preset (and Settings > Projects). So for App/IDE the installer tells the user to allow `estado` in Settings.
- Differences from the brief: none in paths/shapes. Codex Stop-continuation input guard name (`stop_hook_active`) was not re-confirmed.
