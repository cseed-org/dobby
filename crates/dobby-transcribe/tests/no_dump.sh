#!/usr/bin/env bash
# Lets a program collect a dump of everything that crashes, as apport and systemd-coredump do, and crashes
# the process while it holds audio. Such a program gets a dump whatever the limit for dumps is.
# Changes a setting of the computer: for CI only.
set -euo pipefail

folder=$(mktemp -d)
mkdir "$folder/dumps"
# shellcheck disable=SC2016 # for the script that this writes
printf '#!/bin/sh\ncat >"%s/dumps/$1"\n' "$folder" >"$folder/collect"
chmod +x "$folder/collect"
sudo sysctl -q -w "kernel.core_pattern=|$folder/collect %p"
sudo prlimit --core=unlimited:unlimited --memlock=unlimited:unlimited --pid $$
dumps() { find "$folder/dumps" -type f | wc -l; }

# Without this one, no dump would prove nothing. Nobody waits for the program that collects it.
sh -c 'kill -ABRT $$' || true
for _ in $(seq 50); do
    [ "$(dumps)" = 0 ] || break
    sleep 0.1
done
[ "$(dumps)" = 1 ] || { echo "::error::this computer collects no dumps"; exit 1; }

cargo test --locked -p dobby-transcribe --features speech --test process
sleep 3
[ "$(dumps)" = 1 ] || { ls "$folder/dumps"; echo "::error::it left a dump"; exit 1; }
