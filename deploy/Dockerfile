FROM composer:2 AS composer_binary

FROM rust:1.98-slim-bookworm AS rust_build
WORKDIR /app
COPY rust/Cargo.toml rust/Cargo.lock ./
COPY rust/src/ src/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo build --locked --release --bin minify-service \
    && cp target/release/minify-service /tmp/minify-service

FROM rust:1.98-slim-bookworm AS cpp_build
RUN sed -i 's|http://deb.debian.org|https://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources \
    && apt-get -o Acquire::Retries=3 update \
    && apt-get -o Acquire::Retries=3 install -y --no-install-recommends \
       g++ make cmake ca-certificates libssl-dev zlib1g-dev nlohmann-json3-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY rust/Cargo.toml rust/Cargo.lock rust/
COPY rust/src/ rust/src/
COPY cpp/styles/ cpp/styles/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    CARGO_TARGET_DIR=/app/target cargo build --locked --release --manifest-path cpp/styles/Cargo.toml \
    && cp /app/target/release/libminify_styles.a /tmp/
COPY cpp/CMakeLists.txt cpp/
COPY cpp/src/ cpp/src/
RUN cmake -S cpp -B cpp/build -DCMAKE_BUILD_TYPE=Release -DSTYLES_LIB=/tmp/libminify_styles.a \
    && cmake --build cpp/build --parallel 3 --target minify-cpp \
    && cp cpp/build/minify-cpp /tmp/

FROM php:8.4-fpm-bookworm
RUN apt-get update \
    && apt-get install -y --no-install-recommends nginx supervisor unzip \
    && rm -rf /var/lib/apt/lists/* \
    && rm -f /etc/nginx/sites-enabled/default
COPY --from=composer_binary /usr/bin/composer /usr/local/bin/composer
WORKDIR /app

COPY php/composer.json php/composer.lock ./
RUN COMPOSER_ALLOW_SUPERUSER=1 composer install --no-interaction --no-progress --prefer-dist --no-autoloader

COPY php/lib/ lib/
COPY php/builder/ builder/
COPY php/compat/ compat/
COPY php/bootstrap.php php/config.php php/groupsConfig.php php/index.php php/utils.php ./
COPY php/static/ static/
COPY --from=rust_build /tmp/minify-service /usr/local/bin/minify-service
COPY --from=cpp_build /tmp/minify-cpp /usr/local/bin/minify-cpp
COPY php/deploy/nginx-container.conf /etc/nginx/conf.d/default.conf
COPY php/deploy/www.conf /usr/local/etc/php-fpm.d/www.conf
COPY php/deploy/php.ini /usr/local/etc/php/conf.d/minify.ini
COPY deploy/supervisord.conf /etc/supervisor/conf.d/minify.conf
COPY deploy/entrypoint.sh /usr/local/bin/minify-entrypoint

RUN COMPOSER_ALLOW_SUPERUSER=1 composer dump-autoload --optimize --no-interaction \
    && install -d -o www-data -g www-data -m 0750 \
       /opt/tuniu/minify_cache /opt/tuniu/minify_cache/rust /opt/tuniu/minify_cache/cpp /opt/tuniu/minify_cache/shared /run/minify \
    && chown www-data:www-data /app/static \
    && chmod 0755 /usr/local/bin/minify-entrypoint

EXPOSE 8091 8080 8082
ENTRYPOINT ["/usr/local/bin/minify-entrypoint"]
