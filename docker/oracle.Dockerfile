# Linux environment for the C++ oracles of papyrix-reader (the image converters and the bitmap
# drawing of GfxRenderer). Their build uses GNU toolchain options, so it does not link on macOS.
FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      build-essential cmake make pkg-config libexpat1-dev python3 python3-pil ca-certificates git \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /work/repo
