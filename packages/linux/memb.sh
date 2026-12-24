#!/bin/sh
# Starts the memb beside this file. An installer that unpacks the plugin may drop the permission to
# run it, so the hosts call `sh memb.sh ...`, which needs none and puts it back.
dir=${0%/*}
[ -x "$dir/memb" ] || chmod u+x "$dir/memb"
exec "$dir/memb" "$@"
