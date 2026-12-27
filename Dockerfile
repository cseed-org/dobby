# syntax=docker/dockerfile:1
# The Rust version is the one in rust-toolchain.toml; a test compares them.
FROM rust:1.100.0-slim-trixie@sha256:24516ae4487ab804e3db145c93f7240e58e225587ab9b7c62ea31a218727bf67 AS build
WORKDIR /src
COPY . .
# The toolchain file asks for clippy and rustfmt, which a build does not need.
ENV RUSTUP_TOOLCHAIN=1.100.0
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p dobby -p dobby-transcribe \
    && mkdir -p /out/data /out/tunnel \
    && cp target/release/dobby target/release/dobby-transcribe /out/

# No shell and no package manager.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
COPY --from=build /out/dobby /out/dobby-transcribe /usr/local/bin/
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
