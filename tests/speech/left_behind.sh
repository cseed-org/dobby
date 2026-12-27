#!/bin/bash
# Fails if pi.sh left a container, a volume, its image or its files.
set -euo pipefail

left=$(
    docker ps -a --filter name=dobby-speech-test --format 'container {{.Names}}'
    docker volume ls -q | sed 's/^/volume /'
    docker images --digests --format 'image {{.Repository}} {{.Tag}}' | grep '^image python ' || true
    find "${TMPDIR:-/tmp}" -maxdepth 2 -name measure.py 2>/dev/null || true
)
[ -z "$left" ] || { echo "Left behind:"; echo "$left"; exit 1; }
echo "Nothing left behind."
