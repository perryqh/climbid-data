#!/usr/bin/env bash
# Tests scripts/check_boundaries.sh against small throwaway git repos.
set -euo pipefail
script="$(cd "$(dirname "$0")" && pwd)/check_boundaries.sh"
failures=0

# expect <pass|fail> <description> <file> <content>
expect() {
  local want=$1 what=$2 file=$3 content=$4
  local dir
  dir=$(mktemp -d)
  (
    cd "$dir"
    git init -q
    mkdir -p "$(dirname "$file")"
    printf '%s\n' "$content" > "$file"
    git add -A
  )
  if (cd "$dir" && bash "$script" >/dev/null 2>&1); then got=pass; else got=fail; fi
  rm -rf "$dir"
  if [ "$got" = "$want" ]; then
    echo "ok    $what"
  else
    echo "FAIL  $what: expected $want, got $got"
    failures=$((failures + 1))
  fi
}

# Dependencies that must be caught.
expect fail "ort crate" Cargo.toml $'[dependencies]\nort = "2.0"'
expect fail "ort crate, indented table form" crates/x/Cargo.toml $'[dependencies]\n  ort.workspace = true'
expect fail "ort as a dependency table" Cargo.toml $'[dependencies.ort]\nversion = "2"'
expect fail "ort as a dev-dependency table" Cargo.toml $'[dev-dependencies.ort]\nversion = "2"'
expect fail "tract crate" Cargo.toml $'[dependencies]\ntract = "0.23"'
expect fail "tract-onnx crate" Cargo.toml $'[dependencies]\ntract-onnx = "0.23"'
expect fail "candle-core crate" Cargo.toml $'[dependencies]\ncandle-core = "0.9"'
expect fail "burn crate" Cargo.toml $'[dependencies]\nburn = { version = "0.18" }'
expect fail "burn-ndarray crate" Cargo.toml $'[dependencies]\nburn-ndarray = "0.18"'
expect fail "candle-core as a dependency table" Cargo.toml $'[dependencies.candle-core]\nversion = "0.9"'
expect fail "ort for one target" Cargo.toml $'[target.\'cfg(unix)\'.dependencies.ort]\nversion = "2"'
expect fail "tch crate" Cargo.toml $'[dependencies]\ntch = "0.20"'
expect fail "onnxruntime for Android" app/build.gradle.kts 'implementation("com.microsoft.onnxruntime:onnxruntime-android:1.20.0")'
expect fail "LiteRT for Android" app/build.gradle.kts 'implementation("com.google.ai.edge.litert:litert:1.0.1")'
expect fail "TensorFlow Lite" app/build.gradle.kts 'implementation("org.tensorflow:tensorflow-lite:2.16.1")'
expect fail "ML Kit" app/build.gradle.kts 'implementation("com.google.mlkit:object-detection:17.0.2")'
expect fail "MediaPipe" app/build.gradle.kts 'implementation("com.google.mediapipe:tasks-vision:0.10.20")'
expect fail "PyTorch in requirements" requirements.txt 'torch==2.5.0'
expect fail "OpenCV in pyproject" pyproject.toml 'dependencies = ["opencv-python"]'
expect fail "onnxruntime-web in package.json" package.json '{"dependencies": {"onnxruntime-web": "1.20.0"}}'

# Model files.
expect fail "ONNX model" models/xfeat.onnx 'x'
expect fail "safetensors weights" weights/model.safetensors 'x'
expect fail "GGUF weights" model.gguf 'x'
expect fail "upper-case extension" MODEL.TFLITE 'x'

# Look-alikes that must not be caught.
expect pass "sort, export and port in names" Cargo.toml $'[dependencies]\nsort = "1"\nportable-atomic = "1"\nexporter = "1"'
expect pass "tracing is not tract" Cargo.toml $'[dependencies]\ntracing = "0.1"\nabstract = "1"'
expect pass "a burn-in comment is not a crate" Cargo.toml $'# no burn-out\n[dependencies]\nserde = "1"'
expect pass "a Kotlin export function" app/build.gradle.kts 'tasks.register("exportPorts")'
expect pass "Google sign-in libraries" app/build.gradle.kts $'implementation("androidx.credentials:credentials:1.3.0")\nimplementation("com.google.android.libraries.identity.googleid:googleid:1.1.1")'
expect pass "an ordinary JPEG" photos/wall.jpg 'x'
expect pass "a protobuf file" proto/tiles.pb 'x'

if [ "$failures" -gt 0 ]; then
  echo "$failures check(s) failed"
  exit 1
fi
echo "All boundary script checks passed."
