#!/bin/bash
# Starts pi.sh and breaks it off while it works, as a lost SSH connection would.
#   hangup: it gets the signal. reader-gone: nobody reads what it writes any more.
set -euo pipefail

here=$(dirname "$0")
mkfifo pipe
sh "$here/pi.sh" </dev/null >pipe 2>&1 &
test=$!
cat pipe >/dev/null &
reader=$!
for _ in $(seq 60); do
    [ -n "$(docker ps -q --filter name=dobby-speech-test)" ] && break
    sleep 1
done
sleep 10
[ -n "$(docker ps -q --filter name=dobby-speech-test)" ] || { echo "It never started."; exit 1; }
case $1 in
hangup) kill -HUP "$test" ;;
reader-gone) kill "$reader" ;;
esac
for _ in $(seq 40); do
    kill -0 "$test" 2>/dev/null || { echo "It ended."; rm pipe; exit 0; }
    sleep 1
done
echo "It is still running."
exit 1
