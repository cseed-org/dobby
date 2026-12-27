#!/usr/bin/env bash
# Runs the tests with the real model in the image's base, as the image's user, with no place to write to
# and no network. Needs the model in $DOBBY_SPEECH_MODEL.
set -euo pipefail

base=$(sed -n 's/^FROM \(gcr.io[^ ]*\).*/\1/p' Dockerfile)
folder=$(mktemp -d)
test=$(cargo test --locked -p dobby-transcribe --features speech --test speech --no-run --message-format json |
    jq -r 'select(.target.name == "speech" and .executable != null).executable')
cp "$test" "$folder/speech"
cp target/debug/dobby-transcribe "$folder/"
chmod -R a+rX "$folder"

docker run --rm --read-only --network none --cap-drop ALL --security-opt no-new-privileges \
    --user 10001:10001 --ulimit memlock=-1:-1 --ulimit core=-1:-1 \
    -v "$folder:/test:ro" -v "$DOBBY_SPEECH_MODEL:/model:ro" -e DOBBY_SPEECH_MODEL=/model \
    "$base" /test/speech --test-threads 1 --skip without_locked_memory
