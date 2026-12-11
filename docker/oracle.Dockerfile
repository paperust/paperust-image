# Linux environment for the C++ oracles of papyrix-reader (unit tests, reader-test, papyrix-screens).
# Their CMake files use GNU ld options, so they do not link on macOS.
FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      build-essential cmake make pkg-config libexpat1-dev python3 python3-pil ca-certificates git \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /work/papyrust
