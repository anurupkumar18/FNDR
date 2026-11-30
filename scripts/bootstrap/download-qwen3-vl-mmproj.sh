#!/usr/bin/env bash
# Download Qwen3-VL mmproj from the official GGUF repo (filename uses Qwen3VL, no hyphen).
# Usage: ./scripts/bootstrap/download-qwen3-vl-mmproj.sh [models_dir] [Q8_0|F16]
# Default models_dir matches download-local-llm.sh (macOS app support).
set -euo pipefail

MODEL_DIR="${1:-$HOME/Library/Application Support/com.fndr.app/models}"
VARIANT="${2:-Q8_0}"

case "$VARIANT" in
  Q8_0)
    EXPECTED_SHA="f9a68fabba69c3b81e153367b2c7521030b0fa8bb0de400c9599c8e6725f9c82"
    ;;
  F16)
    EXPECTED_SHA="c3d5afbef5287953acd57b4043d2269456e5761a4eaccb3b71b062996970aea5"
    ;;
  *)
    echo "Second arg must be Q8_0 or F16 (got: $VARIANT)" >&2
    exit 1
    ;;
esac

mkdir -p "$MODEL_DIR"
FILE="mmproj-Qwen3VL-2B-Instruct-${VARIANT}.gguf"
URL="https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/52d6c8ffea26cc873ac5ad116f8631268d7eb503/${FILE}"
DEST="$MODEL_DIR/$FILE"

if [[ -f "$DEST" ]] && [[ "$(shasum -a 256 "$DEST" | cut -d ' ' -f 1)" = "$EXPECTED_SHA" ]]; then
  echo "✅ mmproj already present: $DEST"
  exit 0
fi

echo "📥 Downloading $FILE from Hugging Face (~$([ "$VARIANT" = Q8_0 ] && echo 445 || echo 819) MB)..."
curl -L --fail --retry 3 --retry-delay 2 "$URL" -o "$DEST.partial"
if [[ "$(shasum -a 256 "$DEST.partial" | cut -d ' ' -f 1)" != "$EXPECTED_SHA" ]]; then
  echo "Projector checksum failed; the existing model was not replaced." >&2
  rm -f "$DEST.partial"
  exit 1
fi
mv "$DEST.partial" "$DEST"
echo "🎉 mmproj ready at: $DEST"
