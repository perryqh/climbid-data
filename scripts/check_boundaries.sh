#!/usr/bin/env bash
# Fails if this public repo gains model files or ML/computer-vision dependencies.
# See AGENTS.md for what belongs here. scripts/test_check_boundaries.sh tests it.
set -euo pipefail
fail=0

files=$(git ls-files | grep -i -E '\.(onnx|tflite|pt|pth|ckpt|safetensors|gguf|mlmodel|mlpackage|h5|keras)$' || true)
if [ -n "$files" ]; then echo "Model files don't belong in this repo (see AGENTS.md):"; echo "$files"; fail=1; fi

dep_files=$(git ls-files | grep -E '(build\.gradle(\.kts)?|libs\.versions\.toml|Cargo\.toml|requirements[^/]*\.txt|pyproject\.toml|package\.json)$' || true)

# Library names distinctive enough to match anywhere in a dependency file.
deps=$(printf '%s\n' "$dep_files" | xargs -r grep -n -i -E \
  'onnxruntime|tensorflow|tflite|litert|mediapipe|opencv|torch|executorch|mlkit|ncnn|openvino' || true)
if [ -n "$deps" ]; then echo "ML or computer vision dependencies don't belong in this repo (see AGENTS.md):"; echo "$deps"; fail=1; fi

# Rust ML crates whose names are also common words or substrings (ort, tract,
# candle, burn, tch, onnx, and their -suffixed crates): match them only as a
# dependency key, either `name = ...` or a `[dependencies.name]` table.
crates=$(printf '%s\n' "$dep_files" | grep -E 'Cargo\.toml$' | xargs -r grep -n -E \
  '^[[:space:]]*(ort|tch|(tract|candle|burn|onnx)(-[a-z0-9-]+)?)[[:space:]]*(=|\.)|^\[([a-z-]*dependencies|target\..*\.[a-z-]*dependencies)\.(ort|tch|(tract|candle|burn|onnx)(-[a-z0-9-]+)?)\]' || true)
if [ -n "$crates" ]; then echo "ML crates don't belong in this repo (see AGENTS.md):"; echo "$crates"; fail=1; fi

[ $fail -eq 0 ] && echo "Boundary check passed."
exit $fail
