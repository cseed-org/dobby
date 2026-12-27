#!/usr/bin/env bash
# Lets the system write a dump of every program that crashes, and crashes the process while it holds audio.
# Changes a setting of the computer: for CI only.
set -euo pipefail

dumps=$(mktemp -d)
chmod 777 "$dumps"
sudo sysctl -q -w "kernel.core_pattern=$dumps/%e.%p"
sudo prlimit --core=unlimited:unlimited --memlock=unlimited:unlimited --pid $$

# Without this one, no dump would prove nothing.
sh -c 'kill -ABRT $$' || true
[ "$(find "$dumps" -type f | wc -l)" = 1 ] || { echo "::error::this computer writes no dumps"; exit 1; }

# Without `--test` it builds the examples too, which this suite starts.
cargo test --locked -p dobby-transcribe --features speech --no-run
cargo test --locked -p dobby-transcribe --features speech --test process
[ "$(find "$dumps" -type f | wc -l)" = 1 ] || { ls "$dumps"; echo "::error::it left a dump"; exit 1; }
