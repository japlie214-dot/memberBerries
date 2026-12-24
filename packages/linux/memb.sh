#!/bin/sh
# Starts the memb beside this file, also when called through a link. An installer that unpacks the
# plugin may drop the permission to run it, so the hosts call `sh memb.sh ...`, which needs none and
# puts it back.
self=$(readlink -f -- "$0")
dir=${self%/*}
[ -x "$dir/memb" ] || chmod u+x "$dir/memb"
exec "$dir/memb" "$@"
