ARG RUST_IMAGE=rust:1.85-bookworm
ARG RUNTIME_IMAGE=debian:bookworm-slim

FROM ${RUST_IMAGE} AS builder
ARG CARGO_MIRROR_INDEX=""
WORKDIR /src
RUN if [ -n "${CARGO_MIRROR_INDEX}" ]; then \
      mkdir -p /usr/local/cargo && \
      printf '[source.crates-io]\nreplace-with = "mirror"\n[source.mirror]\nregistry = "%s"\n' "${CARGO_MIRROR_INDEX}" > /usr/local/cargo/config.toml; \
    fi
COPY . .
RUN cargo build --release --locked -p ciri-relay --bin zireael-relay

FROM ${RUNTIME_IMAGE}
RUN useradd --system --uid 10001 --no-create-home zireael
COPY --from=builder /src/target/release/zireael-relay /usr/local/bin/zireael-relay
USER zireael
EXPOSE 21115/tcp 21116/tcp 21116/udp 21117/tcp
HEALTHCHECK --interval=15s --timeout=3s --start-period=3s --retries=3 \
  CMD ["/usr/local/bin/zireael-relay", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/zireael-relay"]
