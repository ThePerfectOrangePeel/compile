# syntax=docker/dockerfile:1

# --- Build stage ----------------------------------------------------------
FROM rust:1-slim-bookworm AS builder
WORKDIR /src

# Copy manifests first so layer caching keeps the dependency build when only
# sources change. The template has zero dependencies, so there is no cache
# mount to warm: the release build of the crate itself is the whole job.
COPY Cargo.toml Cargo.lock ./
COPY xtask/Cargo.toml ./xtask/Cargo.toml
COPY xtask/src ./xtask/src
COPY src ./src
COPY benches ./benches

RUN cargo build --release --locked --bin compile

# --- Runtime stage --------------------------------------------------------
# distroless/cc carries glibc and libgcc, which a dynamically linked Rust
# binary needs, and nothing else: no shell, no package manager.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=builder /src/target/release/compile /usr/local/bin/compile
ENTRYPOINT ["/usr/local/bin/compile"]
