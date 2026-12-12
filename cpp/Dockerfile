FROM rust:1.98-slim-bookworm AS styles
WORKDIR /app
COPY rust/Cargo.* rust/
COPY rust/src/ rust/src/
COPY cpp/styles/ cpp/styles/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    CARGO_TARGET_DIR=/app/target cargo build --locked --release --manifest-path cpp/styles/Cargo.toml \
    && cp /app/target/release/libminify_styles.a /tmp/

FROM styles AS comparison
COPY __tests__/rust/stages.rs __tests__/rust/stages.rs
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    CARGO_TARGET_DIR=/app/target cargo build --locked --release --manifest-path rust/Cargo.toml --bin minify-service --bench stages \
    && cp /app/target/release/minify-service /tmp/rust-service \
    && cp "$(ls -t /app/target/release/deps/stages-* | grep -v '\.d$' | head -1)" /tmp/rust-stages

