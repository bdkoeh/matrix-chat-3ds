# Build image: official devkitPro 3DS toolchain plus Rust nightly (needed to build the
# encryption library for the 3DS, which is a "build the standard library yourself" target).
FROM devkitpro/devkitarm:latest
RUN apt-get update && apt-get install -y --no-install-recommends build-essential curl ca-certificates \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
    --default-toolchain nightly --component rust-src
