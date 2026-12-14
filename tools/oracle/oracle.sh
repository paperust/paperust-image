#!/usr/bin/env bash
# Builds and runs the C++ oracle of paperust-image from papyrix-reader. Runs in the oracle
# container: `just oracle <command>`.
#
#   oracle.sh images           convert (BMP, JPEG, PNG) and draw testdata/images with C++ -> testdata/golden/images
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CPP="${PAPYRIX_CPP:-$ROOT/../papyrix-reader}"
BUILD="$ROOT/target/oracle"
JOBS="$(getconf _NPROCESSORS_ONLN)"

[ -f "$CPP/platformio.ini" ] || { echo "papyrix-reader not found at $CPP (set PAPYRIX_CPP)" >&2; exit 1; }

case "${1:-}" in
  images)
    cmake -S "$ROOT/tools/oracle/image" -B "$BUILD/image" -DROOT="$CPP" -DCMAKE_BUILD_TYPE=Release >/dev/null
    cmake --build "$BUILD/image" --parallel "$JOBS" | tail -2
    rm -rf "$ROOT/testdata/golden/images"
    mkdir -p "$ROOT/testdata/golden/images"
    "$BUILD/image/image_oracle" "$ROOT/testdata/images" "$ROOT/testdata/golden/images"
    ;;
  *)
    sed -n '2,5p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
