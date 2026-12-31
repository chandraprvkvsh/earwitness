#!/usr/bin/env bash
# Download the prebuilt sherpa-onnx library (Apache-2.0; contains ONNX Runtime, MIT) and check its SHA-256.
# Needed once before building ew-planner.
set -euo pipefail
cd "$(dirname "$0")/../third_party"
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) kind=linux-x64 ;;
  Darwin-arm64) kind=osx-arm64 ;;
  *) echo "no pinned archive for this system" >&2; exit 1 ;;
esac
line=$(grep -- "-$kind-static-lib" sherpa-onnx.sha256)
name=${line##* }
version=${name#sherpa-onnx-}; version=${version%%-*}
mkdir -p sherpa-onnx
if command -v sha256sum >/dev/null; then sum="sha256sum"; else sum="shasum -a 256"; fi
check() { (cd sherpa-onnx && echo "$line" | $sum -c - >/dev/null 2>&1); }
if ! check; then
  curl --fail --location --proto '=https' --output "sherpa-onnx/$name" \
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/$version/$name"
  check || { rm -f "sherpa-onnx/$name"; echo "wrong SHA-256: removed" >&2; exit 1; }
fi
echo "third_party/sherpa-onnx/$name is right"
