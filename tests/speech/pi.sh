#!/bin/sh
# Measures how fast this computer turns a meeting into text. It runs in one container, as a normal
# user, needs no terminal, and removes everything again, also when it is broken off. See README.md.
#
#   curl -fsSL https://raw.githubusercontent.com/cseed-org/dobby/rewrite/rust/tests/speech/pi.sh | sh
#
# Settings: DOBBY_REF is the branch or commit the other files come from, MINUTES the time limit.
# TEST=crowd measures the same meeting with a crowd talking behind it, instead of speed.
set -u

REF=${DOBBY_REF:-rewrite/rust}
MINUTES=${MINUTES:-15}
TEST=${TEST:-measure}
NAME=dobby-speech-test
IMAGE=python:3.13-slim-trixie@sha256:8ecf205d1da0963036b80808e1d91b2a92c6eb305ecf9e663b5b4934e33d0f1f
DISK_MB=5000
MEMORY_MB=5500

stop() {
    echo "$1" >&2
    exit 1
}

work=
ours=
image_was_here=yes
# shellcheck disable=SC2329 # The traps call it.
clean() {
    trap '' HUP INT TERM PIPE
    trap - EXIT
    [ -z "$ours" ] || docker rm -f "$NAME" >/dev/null 2>&1
    [ "$image_was_here" = yes ] || docker image rm "$IMAGE" >/dev/null 2>&1
    [ -z "$work" ] || rm -rf "$work"
}
trap clean EXIT
trap 'exit 1' HUP INT TERM PIPE

case $MINUTES in '' | *[!0-9]*) stop "MINUTES must be a whole number." ;; esac
case $TEST in measure | crowd) ;; *) stop "TEST must be measure or crowd." ;; esac
[ "$(id -u)" != 0 ] || stop "Run this as a normal user, not as root."
command -v docker >/dev/null || stop "Docker is not installed. See https://docs.docker.com/engine/install/debian/"
docker version --format '{{.Server.Version}}' >/dev/null 2>&1 ||
    stop "Docker does not answer, or this user may not use it. The user must be in the group \"docker\"."
[ "$(docker version --format '{{.Server.Arch}}')" = arm64 ] || stop "This test is for 64-bit ARM, like a Raspberry Pi 5 with a 64-bit system."
[ -z "$(docker ps -aq --filter "name=^/$NAME\$")" ] || stop "This test is already running (container $NAME)."

free_mb=$(awk '/^MemAvailable/ {print int($2 / 1024)}' /proc/meminfo)
[ "$free_mb" -ge "$MEMORY_MB" ] || stop "Only $free_mb MB of memory are free. The test needs $MEMORY_MB MB."
disk_mb=$(df -Pm "$(docker info --format '{{.DockerRootDir}}')" 2>/dev/null | awk 'NR == 2 {print $4}')
[ "${disk_mb:-$DISK_MB}" -ge "$DISK_MB" ] || stop "Only $disk_mb MB of disk are free. The test needs $DISK_MB MB for a while."

work=$(mktemp -d) || stop "Could not make a temporary folder."
here=$(dirname "$0")
for file in measure.py score.py crowd.py; do
    if [ -f "$here/pi.sh" ]; then
        cp "$here/$file" "$work/"
    else
        curl -fsSL -o "$work/$file" "https://raw.githubusercontent.com/cseed-org/dobby/$REF/tests/speech/$file"
    fi || stop "Could not get $file."
done
chmod 755 "$work" && chmod 644 "$work"/*.py

# What a container can't see: the model, the Pi's own record of throttling, and what else runs.
model=$(tr -d '\0' 2>/dev/null </proc/device-tree/model || echo "not a Raspberry Pi")
throttled() { vcgencmd get_throttled 2>/dev/null | cut -d= -f2; }
others=$(docker ps -q | wc -l | tr -d ' ')
bot=no
docker ps --format '{{.Image}} {{.Names}}' | grep -qi dobby && bot=yes
load=$(cut -d' ' -f1 /proc/loadavg)
before=$(throttled)

echo "Measuring speech to text. Up to $MINUTES minutes; it downloads up to 1.4 GB and removes it again." >&2
[ "$bot" = no ] || echo "Dobby is running here. It goes first, and the figures can come out a little slower." >&2

docker image inspect "$IMAGE" >/dev/null 2>&1 || image_was_here=no
docker pull -q "$IMAGE" >/dev/null || stop "Could not get the Python image."

# The other programs on this computer go first: the smallest share of the processor, and the first
# to be ended if memory runs out. measure.py also watches its memory, because Raspberry Pi OS can
# ignore Docker's memory limit.
ours=yes
docker run --rm --name "$NAME" --init --user 65534:65534 --cap-drop ALL \
    --security-opt no-new-privileges --memory 3g --memory-swap 3g --cpu-shares 2 \
    --oom-score-adj 1000 --pids-limit 256 --log-driver none \
    -e HOME=/tmp -e PYTHONDONTWRITEBYTECODE=1 -e "MINUTES=$MINUTES" -v "$work:/test:ro" "$IMAGE" \
    timeout -k 10 "$((MINUTES * 60 + 300))" python -u "/test/$TEST.py" >"$work/result" &
run=$!

# The dots notice a lost connection: writing one fails, and everything is removed.
while kill -0 "$run" 2>/dev/null; do
    printf . >&2 || exit 1
    sleep 5
done
wait "$run"
status=$?
echo >&2

echo "----- copy from here -----"
echo "Computer: $model, $(nproc) cores, $(awk '/^MemTotal/ {print int($2 / 1024 / 1024 + 0.5)}' /proc/meminfo) GB"
echo "Before: load $load, $others other containers, Dobby running: $bot"
echo "Throttled flags (0x0 is good): before ${before:-unknown}, after $(throttled | grep . || echo unknown)"
cat "$work/result"
[ "$status" = 0 ] || echo "The test ended early, with code $status."
echo "----- to here -----"
exit "$status"
