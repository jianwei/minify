ARG RUST_IMAGE=rust:1.98-slim-bookworm
FROM ${RUST_IMAGE} AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo build --locked --release --bin minify-service \
    && cp target/release/minify-service /usr/local/bin/minify-service

FROM debian:bookworm-slim
RUN install -d -o 33 -g 33 -m 0750 /opt/tuniu/minify_cache /app/static /var/www/html
COPY --from=build /usr/local/bin/minify-service /usr/local/bin/
USER 33:33
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/minify-service"]
