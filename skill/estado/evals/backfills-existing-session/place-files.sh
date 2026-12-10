#!/usr/bin/env bash
set -eu
cp -R "$(dirname "$0")/files/." .
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
g() { git -c user.name=dev -c user.email=dev@example.com -c init.defaultBranch=main "$@"; }
g init -q
mk() { printf '%s\n' "$2" >> "$1"; g add -A; GIT_AUTHOR_DATE="$3" GIT_COMMITTER_DATE="$3" g commit -q -m "$4"; }
mk notes.txt "plan written" "2026-12-08T09:00:00+01:00" "docs: export feature plan"
mk model.txt "Item.tags" "2026-12-08T10:30:00+01:00" "feat: Item.tags"
mk store.txt "migration" "2026-12-08T12:10:00+01:00" "feat: migrate todos.json to tags"
mk cli.txt "todo tag" "2026-12-08T15:45:00+01:00" "feat: todo tag command"
