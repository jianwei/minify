#!/bin/sh
set -eu

install -d -o www-data -g www-data -m 0750 /run/minify /opt/tuniu/minify_cache
php /app/compat/export-config.php /var/www/html > /run/minify/config.tmp
mv /run/minify/config.tmp /run/minify/config.json
chown www-data:www-data /run/minify/config.json

exec /usr/bin/supervisord -n -c /etc/supervisor/supervisord.conf
