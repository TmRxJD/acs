#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
if [[ $# -lt 2 || $# -gt 3 ]]; then
  printf 'usage: bash scripts/verify-hermes.sh <hermes-python> <native-sidecar> [hermes-source]\n' >&2
  exit 2
fi
"$1" integrations/hermes/test_connection.py --sidecar "$2"
if [[ $# -eq 3 ]]; then
  PYTHONPATH="$3" "$1" integrations/hermes/test_connection.py --sidecar "$2"
fi
