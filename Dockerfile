# syntax=docker/dockerfile:1
# The speech libraries of dobby-transcribe, as sherpa-onnx released them. A test compares them with
# scripts/speech.sh and with the crate's version.
FROM scratch AS speech-amd64
ADD --checksum=sha256:26b2dcc7d07885bf3d0662c656bd6f8bdd24f83dad024fead68b1571aba052ed \
    https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-linux-x64-static-lib.tar.bz2 /
FROM scratch AS speech-arm64
ADD --checksum=sha256:c0bf26fb6bee71201992fed8b331d5788041f95c5a38697f10d4926787502916 \
    https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-linux-aarch64-static-lib.tar.bz2 /
FROM speech-${TARGETARCH} AS speech

# The Rust version is the one in rust-toolchain.toml; a test compares them.
FROM rust:1.100.0-slim-trixie@sha256:24516ae4487ab804e3db145c93f7240e58e225587ab9b7c62ea31a218727bf67 AS build
WORKDIR /src
COPY . .
# The toolchain file asks for clippy and rustfmt, which a build does not need.
ENV RUSTUP_TOOLCHAIN=1.100.0
# The speech libraries are C++.
RUN apt-get update && apt-get install -y --no-install-recommends g++ && rm -rf /var/lib/apt/lists/*
COPY --from=speech / /speech/
ENV SHERPA_ONNX_ARCHIVE_DIR=/speech
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p dobby -p dobby-transcribe --features dobby-transcribe/speech \
    && mkdir -p /out/data /out/tunnel \
    && cp target/release/dobby target/release/dobby-transcribe /out/

# No shell and no package manager.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
COPY --from=build /out/dobby /out/dobby-transcribe /usr/local/bin/
COPY LICENSE NOTICE docs/third-party-licenses.txt /usr/share/doc/dobby/
# The version of ONNX Runtime that this version of sherpa-onnx is built with.
ADD --checksum=sha256:0e07b95f3a8d6230037707c5c4a2b554d12c4cb67369669ac255635528ffcee2 --chmod=0644 \
    https://raw.githubusercontent.com/microsoft/onnxruntime/v1.28.2/ThirdPartyNotices.txt \
    /usr/share/doc/dobby/onnxruntime-third-party-notices.txt
# A new volume takes its folder's owner.
COPY --from=build --chown=10001:10001 --chmod=0700 /out/data /data
COPY --from=build --chown=10001:10001 --chmod=0700 /out/tunnel /tunnel
USER 10001:10001
EXPOSE 8080
VOLUME /data
HEALTHCHECK --interval=30s --timeout=8s --start-period=20s --retries=3 \
    CMD ["/usr/local/bin/dobby", "health", "ready"]
ENTRYPOINT ["/usr/local/bin/dobby"]
CMD ["run"]
