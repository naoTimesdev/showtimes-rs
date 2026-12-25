#!/bin/sh
# Docker creates missing local folders as root. This gives them to the user that the server runs as.
set -e

if [ "$(id -u)" = 0 ]; then
    find storages ! -user showtimes -exec chown showtimes:showtimes {} +
    exec setpriv --reuid=showtimes --regid=showtimes --clear-groups -- "$@"
fi
exec "$@"
