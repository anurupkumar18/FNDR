#!/usr/bin/env bash
# Explicit developer bootstrap for the same Qwen3-VL 2B bundle as the model picker.
# Downloads 1,552,463,168 bytes when neither file is already verified.
set -euo pipefail

MODEL_DIR="${1:-$HOME/Library/Application Support/com.fndr.app/models}"
mkdir -p "$MODEL_DIR"

LLM_URL="https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/52d6c8ffea26cc873ac5ad116f8631268d7eb503/Qwen3VL-2B-Instruct-Q4_K_M.gguf"
LLM_PATH="$MODEL_DIR/Qwen3VL-2B-Instruct-Q4_K_M.gguf"
EXPECTED_SHA="089d75c52f4b7ffc56ba998ffc50aae89fcafc755f9e7208aacca281dca6c2ae"

if [[ -f "$LLM_PATH" ]] && [[ "$(shasum -a 256 "$LLM_PATH" | cut -d ' ' -f 1)" = "$EXPECTED_SHA" ]]; then
    echo "Qwen3-VL 2B main weights already verified."
else
    echo "Downloading Qwen3-VL 2B main weights (~1.1 GB)..."
    curl -L --fail --retry 3 --retry-delay 2 "$LLM_URL" -o "$LLM_PATH.partial"
    if [[ "$(shasum -a 256 "$LLM_PATH.partial" | cut -d ' ' -f 1)" != "$EXPECTED_SHA" ]]; then
        echo "Model checksum failed; the existing model was not replaced." >&2
        rm -f "$LLM_PATH.partial"
        exit 1
    fi
    mv "$LLM_PATH.partial" "$LLM_PATH"
fi

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
bash "$SCRIPT_DIR/download-qwen3-vl-mmproj.sh" "$MODEL_DIR" Q8_0
echo "Qwen3-VL 2B text and pixel bundle ready at: $MODEL_DIR"
