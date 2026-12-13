#!/usr/bin/env bash
# Builds and runs the C++ oracles from papyrix-reader. Runs in the oracle container: `just oracle <command>`.
#
#   oracle.sh build            build reader-test and papyrix-screens out of tree
#   oracle.sh screens          render all UI scenes to out/oracle/screens/<profile>/*.pgm
#   oracle.sh pages BOOK       dump laid-out pages of a book to out/oracle/pages/<name>/
#   oracle.sh golden           regenerate testdata/golden/pages/*.txt from testdata/books (reader-test
#                              with the real image converters: pictures are placed and listed)
#   oracle.sh epd-trace        regenerate testdata/golden/epd/*.trace from the C++ panel drivers
#   oracle.sh gfx              export built-in fonts to assets/fonts and render testdata/golden/gfx
#                              and the UI element scenes testdata/golden/ui
#   oracle.sh images           convert (BMP, JPEG) and draw testdata/images with C++ -> testdata/golden/images
#   oracle.sh hyphen           export hyphenation tries to assets/hyphenation and reference breaks
#   oracle.sh text             reference results of text helpers (NFC, Arabic and Thai shaping) -> testdata/golden/text
#   oracle.sh migrate          files of the C++ /.papyrix folder -> testdata/golden/migrate (paperust-migrate)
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

# reader-test with the image converters of the firmware instead of its stubs (tools/oracle/reader).
build_reader() {
  cmake -S "$ROOT/tools/oracle/reader" -B "$BUILD/reader" -DROOT="$CPP" -DCMAKE_BUILD_TYPE=Release >/dev/null
  cmake --build "$BUILD/reader" --parallel "$JOBS" | tail -2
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
    build_reader
    rm -rf "$ROOT/testdata/golden/pages"
    mkdir -p "$ROOT/testdata/golden/pages"
    for book in "$ROOT"/testdata/books/*; do
      # The C++ reader-test tool has no support for zipped FB2; the Rust tests compare the
      # zipped book with the plain one.
      case "$book" in *.zip) continue ;; esac
      # Folders (hostile/) hold damaged files, not books with a layout.
      [ -f "$book" ] || continue
      cache="$(mktemp -d)"
      # The cache path differs per run and per host; keep only the layout.
      "$BUILD/reader/reader-test" --dump "$book" "$cache" 2>/dev/null \
        | sed -E 's# -> /.*$##' > "$ROOT/testdata/golden/pages/$(basename "$book").txt"
      rm -rf "$cache"
      echo "$(basename "$book"): $(grep -c -- '--- Page' "$ROOT/testdata/golden/pages/$(basename "$book").txt") pages"
    done
    ;;
  migrate)
    cmake -S "$ROOT/tools/oracle/migrate" -B "$BUILD/migrate" -DROOT="$CPP" -DCMAKE_BUILD_TYPE=Release >/dev/null
    cmake --build "$BUILD/migrate" --parallel "$JOBS" | tail -2
    rm -rf "$ROOT/testdata/golden/migrate"
    "$BUILD/migrate/migrate_oracle" "$ROOT/testdata/golden/migrate"
    ;;
  epd-trace)
    mkdir -p "$BUILD/epd" "$ROOT/testdata/golden/epd"
    g++ -std=c++20 -O1 -DTEST_BUILD -I"$CPP/lib/EInkDisplay/src" \
      "$ROOT/tools/oracle/epd_trace.cpp" "$CPP/lib/EInkDisplay/src/Uc8279X4ProDriver.cpp" \
      "$CPP/lib/EInkDisplay/src/Uc8179X4ProDriver.cpp" "$CPP/lib/EInkDisplay/src/Uc8279X3Driver.cpp" \
      -o "$BUILD/epd/epd_trace"
    "$BUILD/epd/epd_trace" > "$ROOT/testdata/golden/epd/uc8279_x4pro.trace"
    "$BUILD/epd/epd_trace" uc8179 > "$ROOT/testdata/golden/epd/uc8179_x4pro.trace"
    "$BUILD/epd/epd_trace" x3 > "$ROOT/testdata/golden/epd/uc8279_x3.trace"
    echo "uc8279_x3.trace: $(wc -l < "$ROOT/testdata/golden/epd/uc8279_x3.trace") lines"
    echo "uc8179_x4pro.trace: $(wc -l < "$ROOT/testdata/golden/epd/uc8179_x4pro.trace") lines"
    echo "uc8279_x4pro.trace: $(wc -l < "$ROOT/testdata/golden/epd/uc8279_x4pro.trace") lines"
    g++ -std=c++20 -O1 -DTEST_BUILD -I"$CPP/lib/EInkDisplay/include" \
      "$ROOT/tools/oracle/probe_trace.cpp" "$CPP/lib/EInkDisplay/src/X3DisplayProbeClassifier.cpp" -o "$BUILD/epd/probe_trace"
    "$BUILD/epd/probe_trace" > "$ROOT/testdata/golden/epd/probe.trace"
    # Display.cpp of the ESP32-C3 image (SSD1677 on X4, UC8253 on X3) on the mocks of the C++ tests.
    g++ -std=c++20 -O1 -DTEST_BUILD -DPAPYRIX_TARGET_XTEINK_C3=1 -DEINK_DISPLAY_SINGLE_BUFFER_MODE=1 \
      -I"$CPP/lib/EInkDisplay/include" -I"$CPP/lib/EInkDisplay/src" -I"$CPP/test/mocks" -I"$CPP/test/common" \
      -I"$CPP/lib/BoardSupport/include" -I"$CPP/lib/Logging/src" \
      "$ROOT/tools/oracle/display_trace.cpp" "$CPP/lib/EInkDisplay/src/Display.cpp" \
      "$CPP/lib/EInkDisplay/src/Uc8279X3Driver.cpp" "$CPP/lib/EInkDisplay/src/Uc8279SpiBus.cpp" \
      "$CPP/lib/BoardSupport/src/HardwareIdentity.cpp" "$CPP/lib/BoardSupport/src/BoardProfiles.cpp" \
      "$CPP/test/mocks/platform_stubs.cpp" -o "$BUILD/epd/display_trace"
    # The log of the C++ code goes to the same output.
    "$BUILD/epd/display_trace" | grep -v "^\[" > "$ROOT/testdata/golden/epd/ssd1677_x4.trace"
    "$BUILD/epd/display_trace" x3 | grep -v "^\[" > "$ROOT/testdata/golden/epd/uc8253_x3.trace"
    echo "ssd1677_x4.trace: $(wc -l < "$ROOT/testdata/golden/epd/ssd1677_x4.trace") lines"
    echo "uc8253_x3.trace: $(wc -l < "$ROOT/testdata/golden/epd/uc8253_x3.trace") lines"
    echo "probe.trace: $(wc -l < "$ROOT/testdata/golden/epd/probe.trace") lines"
    ;;
  gfx)
    cmake -S "$ROOT/tools/oracle/gfx" -B "$BUILD/gfx" -DROOT="$CPP" -DCMAKE_BUILD_TYPE=Release >/dev/null
    cmake --build "$BUILD/gfx" --parallel "$JOBS" | tail -2
    rm -rf "$ROOT/testdata/golden/gfx"
    mkdir -p "$ROOT/assets/fonts" "$ROOT/testdata/golden/gfx"
    "$BUILD/gfx/gfx_oracle" fonts "$ROOT/assets/fonts"
    "$BUILD/gfx/gfx_oracle" text "$ROOT/testdata/golden/gfx"
    rm -rf "$ROOT/testdata/golden/ui"
    mkdir -p "$ROOT/testdata/golden/ui"
    "$BUILD/gfx/ui_oracle" "$ROOT/testdata/golden/ui"
    ;;
  images)
    cmake -S "$ROOT/tools/oracle/image" -B "$BUILD/image" -DROOT="$CPP" -DCMAKE_BUILD_TYPE=Release >/dev/null
    cmake --build "$BUILD/image" --parallel "$JOBS" | tail -2
    rm -rf "$ROOT/testdata/golden/images"
    mkdir -p "$ROOT/testdata/golden/images"
    "$BUILD/image/image_oracle" "$ROOT/testdata/images" "$ROOT/testdata/golden/images"
    ;;
  hyphen)
    mkdir -p "$BUILD/hyphen" "$ROOT/assets/hyphenation" "$ROOT/testdata/golden/hyphen"
    H="$CPP/lib/Hyphenation/src"
    g++ -std=c++20 -O1 -I"$H" -I"$CPP/lib/Utf8/src" "$ROOT/tools/oracle/hyphen/main.cpp" "$H/Hyphenation.cpp" \
      "$H/Hyphenator.cpp" "$H/HyphenationCommon.cpp" "$H/LiangHyphenation.cpp" "$H/LanguageRegistry.cpp" \
      "$CPP/lib/Utf8/src/Utf8.cpp" -o "$BUILD/hyphen/hyphen_oracle"
    "$BUILD/hyphen/hyphen_oracle" tries "$ROOT/assets/hyphenation"
    "$BUILD/hyphen/hyphen_oracle" breaks "$ROOT/testdata/hyphen/words.txt" > "$ROOT/testdata/golden/hyphen/breaks.txt"
    echo "breaks.txt: $(wc -l < "$ROOT/testdata/golden/hyphen/breaks.txt") lines"
    ;;
  text)
    mkdir -p "$BUILD/text" "$ROOT/testdata/golden/text"
    A="$CPP/lib/ArabicShaper/src" T="$CPP/lib/ThaiShaper/src"
    g++ -std=c++20 -O1 -DTEST_BUILD -I"$CPP/lib/Utf8/src" -I"$A" -I"$T" -I"$CPP/test/mocks" -include Arduino.h \
      "$ROOT/tools/oracle/text/main.cpp" "$CPP/lib/Utf8/src/Utf8Nfc.cpp" "$CPP/lib/Utf8/src/Utf8.cpp" \
      "$A/ArabicShaper.cpp" "$A/ArabicCharacter.cpp" "$T/ThaiCharacter.cpp" "$T/ThaiClusterBuilder.cpp" \
      "$T/ThaiWordBreak.cpp" "$CPP/test/mocks/platform_stubs.cpp" -o "$BUILD/text/text_oracle"
    for kind in nfc:nfc_cases arabic:shaping_cases thai:shaping_cases; do
      "$BUILD/text/text_oracle" "${kind%%:*}" "$ROOT/testdata/text/${kind#*:}.bin" > "$ROOT/testdata/golden/text/${kind%%:*}.txt"
      echo "${kind%%:*}.txt: $(wc -l < "$ROOT/testdata/golden/text/${kind%%:*}.txt") lines"
    done
    ;;
  cpp-tests)
    make -C "$CPP" test-build
    make -C "$CPP" test-run
    ;;
  *)
    sed -n '2,14p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
