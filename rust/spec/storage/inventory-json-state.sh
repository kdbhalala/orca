#!/usr/bin/env bash
# Lists every `*.json` / `*.json.bak.N` filename literal in src/main and src/shared (first site per name).
# Heuristic: includes foreign agent config files Orca only edits. STORAGE.md section 6 classifies the Orca-owned ones.
# Run from the repo root: bash rust/spec/storage/inventory-json-state.sh > rust/spec/storage/json-state-files.txt
set -euo pipefail
grep -rnoE "['\"\`][A-Za-z0-9_.-]+\.json['\"\`]" src/main src/shared --include='*.ts' \
  | grep -vE '\.test\.|fixture|test-support|harness' \
  | awk -F: '{print $3 "\t" $1 ":" $2}' | sort -u \
  | awk -F'\t' '!seen[$1]++'
