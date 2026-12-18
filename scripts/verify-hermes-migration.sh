#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
if [[ $# -lt 3 || $# -gt 4 ]]; then
  printf 'usage: bash scripts/verify-hermes-migration.sh <hermes-python> <acs-sidecar> <legacy-sidecar> [hermes-source]\n' >&2
  exit 2
fi
"$1" integrations/hermes/test_three_layers.py --sidecar "$2" --legacy-sidecar "$3"
if [[ $# -eq 4 ]]; then
  PYTHONPATH="$4" "$1" integrations/hermes/test_three_layers.py --sidecar "$2" --legacy-sidecar "$3"
fi
