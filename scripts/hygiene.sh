#!/usr/bin/env bash
# Repository hygiene checks shared by local runs and CI.

set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

markdownlint-cli2 "**/*.md" "#node_modules"
shellcheck \
  scripts/init.sh \
  scripts/clean-state.sh \
  scripts/check-main-merge.sh \
  scripts/open-promotion-pr.sh \
  scripts/hygiene.sh
shellcheck -s sh .githooks/pre-push
actionlint
zizmor --offline .
gitleaks detect --source . --redact --exit-code 1
typos
cargo deny --locked check bans licenses sources
cargo machete
./scripts/clean-state.sh --skip-baseline
