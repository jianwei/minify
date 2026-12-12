FROM composer:2 AS composer_binary

FROM php:8.4-apache-bookworm

COPY --from=composer_binary /usr/bin/composer /usr/local/bin/composer
WORKDIR /app

COPY composer.json composer.lock ./
RUN apt-get update \
    && apt-get install -y --no-install-recommends unzip \
    && rm -rf /var/lib/apt/lists/* \
    && COMPOSER_ALLOW_SUPERUSER=1 composer install --no-interaction --no-progress --prefer-dist --no-autoloader

COPY lib/ lib/
COPY builder/ builder/
COPY rust/compat/ rust/compat/
COPY bootstrap.php config.php groupsConfig.php index.php utils.php ./
COPY static/.htaccess static/gen.php static/lib.php static/
COPY rust/deploy/compat-vhost.conf /etc/apache2/sites-available/000-default.conf
COPY rust/deploy/compat-php.ini /usr/local/etc/php/conf.d/minify.ini

RUN COMPOSER_ALLOW_SUPERUSER=1 composer dump-autoload --optimize --no-interaction \
    && install -d -o www-data -g www-data -m 0750 /opt/tuniu/minify_cache \
    && chown www-data:www-data /app/static
