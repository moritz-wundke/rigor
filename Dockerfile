# syntax=docker/dockerfile:1

FROM rust:1.85-bookworm AS builder
WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY rigor-bench ./rigor-bench

RUN cargo build --release --locked --bin rigor

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 10001 rigor

COPY --from=builder /src/target/release/rigor /usr/local/bin/rigor
COPY LICENSE README.md /usr/local/share/doc/rigor/

USER rigor
WORKDIR /workspace
EXPOSE 8787

ENTRYPOINT ["rigor"]
CMD ["proxy", "--host", "0.0.0.0", "--port", "8787"]
