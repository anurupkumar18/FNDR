#!/usr/bin/env bash
# Open the locally built Investigate demonstration with its synthetic profile.
set -euo pipefail
repo="$(cd "$(dirname "$0")/../.." && pwd)"
profile="$repo/src-tauri/target/investigate-demo-office-pm-v2"
app="$repo/src-tauri/target/FNDR Investigate Demo Final.app"

if [[ ! -d "$profile/lancedb" || ! -f "$profile/onboarding.json" || ! -f "$profile/models/all-MiniLM-L6-v2.onnx" ]]; then
  echo "The synthetic Investigate profile or its local model is missing: $profile" >&2
  exit 1
fi
if [[ ! -x "$app/Contents/MacOS/fndr" ]]; then
  echo "The locally built Investigate demo app is missing: $app" >&2
  exit 1
fi
if pgrep -x fndr >/dev/null; then
  echo "FNDR is already running. Quit it before opening the synthetic demo." >&2
  exit 1
fi

open -n --env "FNDR_DATA_DIR=$profile" --env "FNDR_EMBED_MODEL_DIR=$profile/models" --env "TZ=America/Denver" "$app"
