FROM composer:2 AS composer_binary

FROM php:8.4-fpm-bookworm

COPY --from=composer_binary /usr/bin/composer /usr/local/bin/composer
WORKDIR /app

RUN apt-get update \
    && apt-get install -y --no-install-recommends nginx unzip \
    && rm -rf /var/lib/apt/lists/* \
    && rm -f /etc/nginx/sites-enabled/default

COPY composer.json composer.lock ./
RUN COMPOSER_ALLOW_SUPERUSER=1 composer install --no-interaction --no-progress --prefer-dist --no-autoloader

COPY lib/ lib/
COPY builder/ builder/
COPY compat/ compat/
COPY bootstrap.php config.php groupsConfig.php index.php utils.php ./
COPY static/ static/
COPY deploy/nginx-container.conf /etc/nginx/conf.d/default.conf
COPY deploy/www.conf /usr/local/etc/php-fpm.d/www.conf
COPY deploy/php.ini /usr/local/etc/php/conf.d/minify.ini

RUN COMPOSER_ALLOW_SUPERUSER=1 composer dump-autoload --optimize --no-interaction \
    && install -d -o www-data -g www-data -m 0750 /opt/tuniu/minify_cache \
    && chown www-data:www-data /app/static

EXPOSE 8091
CMD ["sh", "-c", "php-fpm -F & exec nginx -g 'daemon off;'"]
