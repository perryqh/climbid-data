#!/usr/bin/env bash
# Fails if this public repo gains model files or ML/computer-vision dependencies.
# See AGENTS.md for what belongs here.
set -euo pipefail
fail=0

files=$(git ls-files | grep -E '\.(onnx|tflite|pt|pth|safetensors)$' || true)
if [ -n "$files" ]; then echo "Model files don't belong in this repo (see AGENTS.md):"; echo "$files"; fail=1; fi

deps=$(git ls-files | grep -E '(build\.gradle(\.kts)?|libs\.versions\.toml|Cargo\.toml|requirements[^/]*\.txt|pyproject\.toml)$' \
  | xargs -r grep -n -i -E 'onnxruntime|tensorflow-lite|tflite|litert|opencv|torch' || true)
if [ -n "$deps" ]; then echo "ML or computer vision dependencies don't belong in this repo (see AGENTS.md):"; echo "$deps"; fail=1; fi

[ $fail -eq 0 ] && echo "Boundary check passed."
exit $fail
