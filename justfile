# paperust-image. Host recipes run inside `nix develop`; the C++ oracle runs in Docker.

cpp_dir := env("PAPYRIX_CPP", justfile_directory() / ".." / "papyrix-reader")

default:
    @just --list

# Format, lint and test.
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace

test:
    cargo test --workspace

fuzz_targets := "jpeg png"

# cargo-fuzz wants nightly; RUSTC_BOOTSTRAP lets the stable rustc of the dev shell take its flags.
# Without a sanitizer: the crate has no unsafe code, the fuzzer looks for panics, hangs and
# memory growth (rss_limit_mb; libFuzzer checks single allocations only under a sanitizer).
# Findings land in fuzz/artifacts/<target>, logs in fuzz/logs.
# Fuzz the decoders: every target for SECONDS in parallel, or only the named ones (`just fuzz 60 png`).
fuzz seconds="300" *targets=fuzz_targets:
    #!/usr/bin/env sh
    set -e
    cd fuzz
    mkdir -p logs
    for target in {{targets}}; do
      mkdir -p corpus/$target
      # The test images seed every target; new inputs go to corpus/<target>.
      RUSTC_BOOTSTRAP=1 cargo fuzz run -s none $target corpus/$target ../testdata/images -- \
        -max_total_time={{seconds}} -rss_limit_mb=256 -timeout=10 > logs/$target.log 2>&1 &
    done
    status=0
    for job in $(jobs -p); do wait $job || status=1; done
    for target in {{targets}}; do printf '%-16s %s\n' $target "$(grep -E '^Done|^SUMMARY|panicked' logs/$target.log | head -1)"; done
    exit $status

# C++ oracle in a Linux container: regenerate testdata/golden/images (see tools/oracle/oracle.sh).
# The C++ sources are papyrix-reader next to this repository, or PAPYRIX_CPP.
oracle *args="images":
    docker build -q -t paperust-image-oracle -f docker/oracle.Dockerfile docker
    docker run --rm \
      -v "{{justfile_directory()}}":/work/repo \
      -v "{{cpp_dir}}":/work/papyrix-reader:ro \
      -e PAPYRIX_CPP=/work/papyrix-reader \
      paperust-image-oracle tools/oracle/oracle.sh {{args}}
