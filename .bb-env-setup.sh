#!/usr/bin/env bash
set -u

log() { printf '.bb-env-setup.sh: %s\n' "$*" >&2; }

[ -z "${CI:-}" ] || exit 0
[ -f package-lock.json ] || exit 0
command -v npm >/dev/null 2>&1 || { log 'npm not found, skipping install'; exit 0; }

out="$(mktemp 2>/dev/null)" || out=''
trap '[ -z "$out" ] || rm -f "$out"' EXIT

run() {
  if "$@" >"${out:-/dev/null}" 2>&1; then return 0; fi
  log "'$*' failed:"
  [ -z "$out" ] || tail -n 20 "$out" >&2
  return 1
}

can_clone() {
  [ "$(uname -s)" = Darwin ] || return 1
  [ ! -e node_modules ] && [ ! -L node_modules ] || return 1
  common="$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null)" || return 1
  main="$(cd "$(dirname "$common")" 2>/dev/null && pwd -P)" || return 1
  [ "$main" != "$(pwd -P)" ] || return 1
  [ -d "$main/node_modules" ] || return 1
  cmp -s package-lock.json "$main/package-lock.json" || return 1
  [ "$(stat -f %d .)" = "$(stat -f %d "$main")" ] || return 1
  mp="$(df -P . | awk 'NR==2 {print $NF}')"
  mount | grep -q " on $mp (apfs" || return 1
}

if can_clone; then
  if run cp -c -R "$main/node_modules" node_modules; then
    run npm install --prefer-offline --no-audit --no-fund ||
      log 'kept the node_modules cloned from the main checkout; run npm install by hand'
    git diff --quiet -- package-lock.json 2>/dev/null || git checkout -q -- package-lock.json
    exit 0
  fi
  log 'clone failed, falling back to npm ci'
  rm -rf node_modules
fi

run npm ci --no-audit --no-fund || log 'npm ci failed; run it by hand'
exit 0
