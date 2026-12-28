#!/usr/bin/env bash
# Runs the tests with the real model where nothing can be written and there is no network. What works there
# leaves nothing on a disk. Needs systemd, the built tests, and the model in $DOBBY_SPEECH_MODEL.
set -euo pipefail

test=$(cargo test --locked -p dobby-transcribe --features speech --test speech --no-run --message-format json |
    jq -r 'select(.target.name == "speech" and .executable != null).executable')

# `strict` leaves the home folders out: ProtectHome is for them.
shut_in() {
    sudo systemd-run --quiet --wait --pipe --collect --uid "$(id -u)" --setenv "DOBBY_SPEECH_MODEL=$DOBBY_SPEECH_MODEL" \
        -p ProtectSystem=strict -p ProtectHome=read-only -p PrivateNetwork=yes \
        -p CapabilityBoundingSet= -p NoNewPrivileges=yes \
        -p LimitMEMLOCK=infinity -p LimitCORE=infinity "$@"
}

# Without this, the rest would prove nothing.
for folder in /tmp /var/tmp "$PWD" "$HOME"; do
    if shut_in touch "$folder/dobby-was-here" 2>/dev/null; then
        echo "::error::$folder can be written to"
        exit 1
    fi
done

# Three of them write a file themselves.
shut_in "$test" --test-threads 1 --skip without_locked_memory --skip may_not_read --skip nothing_that_it_is_refused
