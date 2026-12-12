#!/usr/bin/env bash
# Builds and runs the C++ oracles from papyrix-reader. Runs in the oracle container: `just oracle <command>`.
#
#   oracle.sh build            build reader-test and papyrix-screens out of tree
#   oracle.sh screens          render all UI scenes to out/oracle/screens/<profile>/*.pgm
#   oracle.sh pages BOOK       dump laid-out pages of a book to out/oracle/pages/<name>/
#   oracle.sh golden           regenerate testdata/golden/pages/*.txt from testdata/books
#   oracle.sh epd-trace        regenerate testdata/golden/epd/*.trace from the C++ panel drivers
#   oracle.sh gfx              export built-in fonts to assets/fonts and render testdata/golden/gfx
#   oracle.sh cpp-tests        build and run the C++ unit tests (in the papyrix-reader tree)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CPP="${PAPYRIX_CPP:-$ROOT/../papyrix-reader}"
BUILD="$ROOT/target/oracle"
OUT="$ROOT/out/oracle"
JOBS="$(getconf _NPROCESSORS_ONLN)"

[ -f "$CPP/platformio.ini" ] || { echo "papyrix-reader not found at $CPP (set PAPYRIX_CPP)" >&2; exit 1; }

build() {
  cmake -S "$CPP/tools/reader-test" -B "$BUILD/reader-test" -DCMAKE_BUILD_TYPE=Release >/dev/null
  cmake --build "$BUILD/reader-test" --parallel "$JOBS"
  cmake -S "$CPP/tools/screens" -B "$BUILD/screens" -DCMAKE_BUILD_TYPE=Release >/dev/null
  cmake --build "$BUILD/screens" --parallel "$JOBS"
}

case "${1:-}" in
  build)
    build
    ;;
  screens)
    [ -x "$BUILD/screens/papyrix-screens" ] || build
    "$BUILD/screens/papyrix-screens" --self-test
    for profile in x4 x3 touch; do
      rm -rf "$OUT/screens/$profile"
      mkdir -p "$OUT/screens/$profile"
      "$BUILD/screens/papyrix-screens" "$OUT/screens/$profile" "$profile"
      echo "$profile: $(find "$OUT/screens/$profile" -name '*.pgm' | wc -l | tr -d ' ') scenes"
    done
    ;;
  pages)
    book="${2:?usage: oracle.sh pages BOOK}"
    [ -x "$BUILD/reader-test/reader-test" ] || build
    name="$(basename "${book%.*}")"
    rm -rf "$OUT/pages/$name"
    mkdir -p "$OUT/pages/$name"
    "$BUILD/reader-test/reader-test" --dump "$book" "$OUT/pages/$name"
    ;;
  golden)
    [ -x "$BUILD/reader-test/reader-test" ] || build
    rm -rf "$ROOT/testdata/golden/pages"
    mkdir -p "$ROOT/testdata/golden/pages"
    for book in "$ROOT"/testdata/books/*; do
      cache="$(mktemp -d)"
      # The cache path differs per run and per host; keep only the layout.
      "$BUILD/reader-test/reader-test" --dump "$book" "$cache" 2>/dev/null \
        | sed -E 's# -> /.*$##' > "$ROOT/testdata/golden/pages/$(basename "$book").txt"
      rm -rf "$cache"
      echo "$(basename "$book"): $(grep -c -- '--- Page' "$ROOT/testdata/golden/pages/$(basename "$book").txt") pages"
    done
    ;;
  epd-trace)
    mkdir -p "$BUILD/epd" "$ROOT/testdata/golden/epd"
    g++ -std=c++20 -O1 -DTEST_BUILD -I"$CPP/lib/EInkDisplay/src" \
      "$ROOT/tools/oracle/epd_trace.cpp" "$CPP/lib/EInkDisplay/src/Uc8279X4ProDriver.cpp" \
      "$CPP/lib/EInkDisplay/src/Uc8179X4ProDriver.cpp" -o "$BUILD/epd/epd_trace"
    "$BUILD/epd/epd_trace" > "$ROOT/testdata/golden/epd/uc8279_x4pro.trace"
    "$BUILD/epd/epd_trace" uc8179 > "$ROOT/testdata/golden/epd/uc8179_x4pro.trace"
    echo "uc8179_x4pro.trace: $(wc -l < "$ROOT/testdata/golden/epd/uc8179_x4pro.trace") lines"
    echo "uc8279_x4pro.trace: $(wc -l < "$ROOT/testdata/golden/epd/uc8279_x4pro.trace") lines"
    g++ -std=c++20 -O1 -DTEST_BUILD -I"$CPP/lib/EInkDisplay/include" \
      "$ROOT/tools/oracle/probe_trace.cpp" "$CPP/lib/EInkDisplay/src/X3DisplayProbeClassifier.cpp" -o "$BUILD/epd/probe_trace"
    "$BUILD/epd/probe_trace" > "$ROOT/testdata/golden/epd/probe.trace"
    echo "probe.trace: $(wc -l < "$ROOT/testdata/golden/epd/probe.trace") lines"
    ;;
  gfx)
    cmake -S "$ROOT/tools/oracle/gfx" -B "$BUILD/gfx" -DROOT="$CPP" -DCMAKE_BUILD_TYPE=Release >/dev/null
    cmake --build "$BUILD/gfx" --parallel "$JOBS" | tail -2
    rm -rf "$ROOT/testdata/golden/gfx"
    mkdir -p "$ROOT/assets/fonts" "$ROOT/testdata/golden/gfx"
    "$BUILD/gfx/gfx_oracle" fonts "$ROOT/assets/fonts"
    "$BUILD/gfx/gfx_oracle" text "$ROOT/testdata/golden/gfx"
    ;;
  cpp-tests)
    make -C "$CPP" test-build
    make -C "$CPP" test-run
    ;;
  *)
    sed -n '2,11p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
