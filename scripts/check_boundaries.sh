#!/usr/bin/env bash
# Fails if a public repo (crag-map or crag-pack) gains code or files that belong in private crag-sight.
# Run from the repo root. Docs (AGENTS.md, docs/) may mention these words; code may not.
set -euo pipefail
fail=0

files=$(git ls-files | grep -E '\.(onnx|tflite|pt|pth|safetensors)$|(^|/)wallid[^/]*\.db$' || true)
if [ -n "$files" ]; then echo "Model or index files belong in crag-sight:"; echo "$files"; fail=1; fi

deps=$(git ls-files | grep -E '(build\.gradle(\.kts)?|libs\.versions\.toml|Cargo\.toml|requirements[^/]*\.txt|pyproject\.toml)$' \
  | xargs -r grep -n -i -E 'onnxruntime|tensorflow-lite|tflite|litert|opencv|torch' || true)
if [ -n "$deps" ]; then echo "ML or vision dependencies belong in crag-sight:"; echo "$deps"; fail=1; fi

terms=$(git ls-files | grep -v -E '^(AGENTS\.md|CLAUDE\.md|README\.md|docs/|scripts/check_boundaries\.sh)' \
  | xargs -r grep -n -i -E 'ref_local|ref_global|climb_line|homography|eval-wallid|xfeat|dinov2' || true)
if [ -n "$terms" ]; then echo "Matcher code belongs in crag-sight:"; echo "$terms"; fail=1; fi

[ $fail -eq 0 ] && echo "Boundary check passed."
exit $fail
