FROM rust:1.100.0-bookworm AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates/coordinator/ crates/coordinator/
COPY crates/runner/ crates/runner/
COPY crates/model-budget/ crates/model-budget/
RUN cargo build --release --locked --package coordinator

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends curl \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -m 0750 -o 10001 -g 10001 \
        /var/lib/abts /var/lib/abts/db /var/lib/abts/evidence \
        /var/lib/abts/assets /var/lib/abts/assets/skills /var/lib/abts/assets/knowledge
COPY --from=build /build/target/release/coordinator /usr/local/bin/coordinator
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/coordinator"]
