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


FROM rust:1.98-slim-bookworm AS build
RUN sed -i 's|http://deb.debian.org|https://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources \
    && apt-get -o Acquire::Retries=3 update && apt-get -o Acquire::Retries=3 install -y --no-install-recommends \
    g++ make cmake ca-certificates libssl-dev zlib1g-dev nlohmann-json3-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=styles /tmp/libminify_styles.a /tmp/
COPY cpp/CMakeLists.txt ./
COPY cpp/src/ src/
RUN cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DSTYLES_LIB=/tmp/libminify_styles.a \
    && cmake --build build --parallel 3 --target minify-cpp \
    && strip build/minify-cpp

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends libssl3 zlib1g \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -o 33 -g 33 -m 0750 /opt/tuniu/minify_cache /app/static /var/www/html
COPY --from=build /app/build/minify-cpp /usr/local/bin/
USER 33:33
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/minify-cpp"]
