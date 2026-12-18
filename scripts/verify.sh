#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")/.."

# Bound compiler concurrency on hosts also running model/agent workloads.
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}"
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"

# Optional explicit runtime homes for isolated command runners; no machine configuration changes.
if [[ -n "${2:-}" ]]; then export CARGO_HOME="$2"; fi
if [[ -n "${3:-}" ]]; then export RUSTUP_HOME="$3"; fi

case "${1:-all}" in
  test) cargo test --workspace --all-targets ;;
  lint) cargo clippy --workspace --all-targets -- -D warnings ;;
  fmt) cargo fmt --all -- --check ;;
  all)
    cargo test --workspace --all-targets
    cargo clippy --workspace --all-targets -- -D warnings
    cargo fmt --all -- --check
    ;;
  *) printf 'usage: bash scripts/verify.sh [all|test|lint|fmt] [cargo-home] [rustup-home]\n' >&2; exit 2 ;;
esac
