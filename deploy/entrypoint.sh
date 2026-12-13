#!/bin/sh
set -eu

install -d -o www-data -g www-data -m 0750 /run/minify /opt/tuniu/minify_cache /opt/tuniu/minify_cache/shared
: "${MINIFY_SHARED_CACHE:=/opt/tuniu/minify_cache/shared}"
export MINIFY_SHARED_CACHE
php /app/compat/export-config.php /var/www/html > /run/minify/config.tmp
mv /run/minify/config.tmp /run/minify/config.json
chown www-data:www-data /run/minify/config.json
if [ -d /mutable ]; then chown www-data:www-data /mutable; fi

exec /usr/bin/supervisord -n -c /etc/supervisor/supervisord.conf
