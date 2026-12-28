#!/usr/bin/env bash
# Tries recording.sh in CI: tests/pi/try.sh <image>. The other program is played by a small server, once quick
# and once slow. Whatever goes wrong, nothing may be left without being named, and nothing else may be touched.
set -euo pipefail

work=$(mktemp -d)
export TMPDIR="$work/tmp" DOBBY_IMAGE=$1 DOBBY_REPOSITORY="file://$PWD" VERBOSE=1 ASKED="$work/asked"
mkdir "$TMPDIR" "$work/bin"
image=$1
server=
git tag --force test-0 >/dev/null
trap 'kill "$server" 2>/dev/null; git tag --delete test-0 >/dev/null; rm -rf "$work"' EXIT

# Only this whole address answers with 200, and slowly while the file is there.
OTHER='http://127.0.0.1:8099/api/health?of=all'
python3 - "$work/slow" <<'PYTHON' &
import http.server, os, sys, time

class Answer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if os.path.exists(sys.argv[1]):
            time.sleep(4)
        self.send_response(200 if self.path == "/api/health?of=all" else 404)
        self.end_headers()

    def log_message(self, *_):
        pass

http.server.ThreadingHTTPServer(("127.0.0.1", 8099), Answer).serve_forever()
PYTHON
server=$!
until curl -fsS "$OTHER" 2>/dev/null; do sleep 0.2; done

everything() {
  docker ps --all --quiet --no-trunc | sort
  docker volume ls --quiet | sort
  docker network ls --quiet --no-trunc | sort
  docker image ls --quiet --no-trunc | sort
  ls -A "$TMPDIR"
}
wrong() { echo "::error::$1"; exit 1; }
says() { grep -qE -- "$1" "$work/said" || wrong "it doesn't say: $1"; }
silent() { ! grep -qE -- "$1" "$work/said" || wrong "it says: $1"; }

# In Docker's place: it writes down what it is asked. There is always one container of this run, and nothing
# else. With HANG, it never answers again once Compose was asked for something.
cat >"$work/bin/docker" <<'DOCKER'
#!/bin/sh
echo "$*" >>"$ASKED"
[ ! -e "$ASKED.hangs" ] || exec sleep 600
case "$*" in
  context*) echo unix:///nowhere ;;
  "info --format"*) echo / ;;
  compose*) if [ -n "${HANG:-}" ]; then touch "$ASKED.hangs"; exec sleep 600; fi ;;
  ps*--format*) [ -n "${HANG:-}" ] || echo 0123456789ab ;;
esac
DOCKER
chmod +x "$work/bin/docker"
sed '/^main; exit$/d' tests/pi/recording.sh >"$work/functions"
# Runs $1 as a part of a test that has just begun.
part() {
  rm -rf "$ASKED" "$TMPDIR"
  mkdir -p "$TMPDIR/precious"
  echo kept >"$TMPDIR/precious/file"
  # shellcheck disable=SC2016 # for that shell
  HAPPENED=$1 PATH="$work/bin:$PATH" DOBBY_IMAGE=example.org/made-up:1 sh -c '. "$1"
    IMAGE_GOES=yes
    ROOT=$(cd "$TMPDIR" && pwd -P)
    make_the_folder
    trap clean EXIT
    trap "fail slow" USR1
    eval "$HAPPENED"' part "$work/functions" >"$work/said" 2>&1 || true
  cat "$work/said"
  [ "$(cat "$TMPDIR/precious/file")" = kept ] || wrong "it deleted something else after: $1"
}

echo "== it deletes only the folder that it made, and otherwise nothing"
# shellcheck disable=SC2016 # for the shell above
for happened in 'FOLDER=' 'unset FOLDER' 'MADE=' 'ROOT=' 'FOLDER=/' 'FOLDER=$ROOT' 'FOLDER=$ROOT/precious' \
  'FOLDER=$ROOT/$PROJECT.' 'FOLDER=$FOLDER/../precious' 'FOLDER=$FOLDER/' \
  'rmdir "$FOLDER"; ln -s "$ROOT/precious" "$FOLDER"' 'mv "$FOLDER" "$ROOT/moved"; mkdir "$FOLDER"'; do
  echo "after: $happened"
  part "$happened"
  says 'nothing was deleted'
  if grep -sw rm "$ASKED"; then wrong "it asked Docker to delete something"; fi
done
part :
[ "$(ls -A "$TMPDIR")" = precious ] || wrong "its folder is left"
[ "$(tail -n 1 "$work/said")" = 'LEFT, remove it by hand: container 0123456789ab' ] || wrong "it doesn't name what is left"
[ "$(grep -w rm "$ASKED" | sort -u)" = 'image rm example.org/made-up:1
network rm dobby-test_default
rm --force 0123456789ab
volume rm dobby-test_data
volume rm dobby-test_tunnel' ] || { cat "$ASKED"; wrong "it asked Docker for something else"; }

echo "== it stops without a watcher, and also when the disk is full"
# shellcheck disable=SC2016
part 'sleep 60 & WATCHERS=$!; (sleep 1; kill -9 "$WATCHERS") & sleep 60 & attend; echo "it went on"'
says 'one of its own watchers ended'
silent 'it went on'
# shellcheck disable=SC2016
part 'ask() { echo 5; }; echo now >"$FOLDER/part"; ln -s /dev/full "$FOLDER/answers"
  watch_the_other & WATCHERS=$!; sleep 60 & attend; echo "it went on"'
says '^Stopped: slow'
silent 'it went on'

echo "== it doesn't begin without room"
part 'free_memory() { echo 1000000; }; look_for_room; echo "it went on"'
says 'needs 1800 MB of free memory, and there are 1000'
part 'free_disk() { echo 1000000; }; look_for_room; echo "it went on"'
says 'needs 1600 MB of free disk space for Docker, and there are 1000'
silent 'it went on'
rm -r "$TMPDIR/precious"

echo "== it ends when Docker hangs, and names what may be left"
rm -f "$ASKED"
SECONDS=0
if HANG=yes PATH="$work/bin:$PATH" DOBBY_TEST_LIMIT=22 DOBBY_TEST_CLEANING=8 \
  sh tests/pi/recording.sh test-0 "$OTHER" >"$work/said" 2>&1; then wrong "it went on"; fi
cat "$work/said"
[ "$SECONDS" -lt 50 ] || wrong "it took $SECONDS seconds"
says '^Stopped: it took longer than it may'
last=$(tail -n 1 "$work/said")
[ "$last" = "LEFT, remove it by hand: each container that begins with dobby-test-dobby-run-, network dobby-test_default, volume dobby-test_data, volume dobby-test_tunnel, image $image" ] ||
  wrong "it doesn't name what may be left"
[ -z "$(ls -A "$TMPDIR")" ] || wrong "its folder is left"

begins() { if sh tests/pi/recording.sh test-0 "$1" >"$work/said" 2>&1; then wrong "it went on"; fi; }
echo "== it begins only with an address that answers quickly with 200"
begins http://127.0.0.1:8099/healthz
says "doesn't answer with 200"
touch "$work/slow"
begins "$OTHER"
says 'takes more than 1 second already'
rm "$work/slow"

echo "== it leaves alone what is there already, also with its own name"
docker volume create dobby-test_data >/dev/null
begins "$OTHER"
says 'is here already. It was left alone'
docker volume inspect dobby-test_data >/dev/null
docker volume rm dobby-test_data >/dev/null

# Of others, with names that are nearly the same. They have to be there at the end.
docker volume create dobby-test_data2 >/dev/null
docker network create dobby-test_default2 >/dev/null
docker create --name dobby-test-dobby-run-0 --label com.docker.compose.project=dobby-test2 \
  --label com.docker.compose.project.working_dir=/srv/dobby-test/dobby "$image" >/dev/null
without=$(everything)
# As if someone had loaded the test image. No registry has it, so a download would fail.
unset DOBBY_IMAGE
loaded=ghcr.io/cseed-org/dobby:test-0
docker commit --change "LABEL org.opencontainers.image.revision=0000" dobby-test-dobby-run-0 "$loaded" >/dev/null
if sh tests/pi/recording.sh test-0 "$OTHER" --remove-image >"$work/said" 2>&1; then wrong "it went on"; fi
says 'was not built from the files of test-0'
[ "$(everything)" = "$without" ] || wrong "something is left or gone"
docker commit --change "LABEL org.opencontainers.image.revision=$(git rev-parse HEAD)" dobby-test-dobby-run-0 "$loaded" >/dev/null
before=$(everything)

echo "== it measures, and leaves nothing"
sh tests/pi/recording.sh test-0 "$OTHER" 2>"$work/docker" | tee "$work/said" || { cat "$work/docker"; wrong "it failed"; }
says '^  ready, the first time after the download: [0-9.]+ s'
says '^  ready, once more: [0-9.]+ s'
says '^  Landlock: yes'
says 'heard a made-up sound and ended'
says '^  of each, for the container alone: [0-9.]+ s'
# The model alone has 600 MB in files.
says '^Most memory .*: ([5-9][0-9]{2}|1[0-9]{3}) MB'
says '^  during the download: slowest 0\.'
says '^  while the speech program worked: slowest 0\.'
says "^The image $loaded was here before, and stays"
[ "$(tail -n 1 "$work/said")" = "Everything of this test is removed." ] || wrong "it doesn't end as it should"
[ "$(everything)" = "$before" ] || wrong "something is left or gone"
if grep -F -e "$(hostname)" -e 127.0.0.1 -e "$HOME" "$work/said"; then wrong "it names this machine"; fi

echo "== it stops when the other program gets slow, runs only once, and removes the image if it is told to"
(sleep 20; touch "$work/slow") &
(sleep 5; sh tests/pi/recording.sh test-0 "$OTHER" >"$work/second" 2>&1 || true) &
second=$!
# What Compose writes on a container is what the script looks for.
(
  until docker ps --quiet --filter label=com.docker.compose.project=dobby-test | grep -q .; do sleep 0.2; done
  docker ps --filter label=com.docker.compose.project=dobby-test \
    --format '{{.Label "com.docker.compose.project.working_dir"}}' >"$work/label"
) &
if sh tests/pi/recording.sh test-0 "$OTHER" --remove-image >"$work/said" 2>/dev/null; then wrong "it went on"; fi
cat "$work/said"
wait "$second"
[ "$(cat "$work/second")" = "Stopped: another one runs already." ] || { cat "$work/second"; wrong "a second one ran"; }
says 'took more than 3 seconds 3 times'
[ "$(tail -n 1 "$work/said")" = "Everything of this test is removed." ] || wrong "it doesn't end as it should"
[ "$(everything)" = "$without" ] || wrong "something is left or gone"
grep -qE "^$TMPDIR/dobby-test\.[A-Za-z0-9]{8}/dobby$" "$work/label" || { cat "$work/label"; wrong "another label"; }

docker rm --volumes dobby-test-dobby-run-0 >/dev/null
docker network rm dobby-test_default2 >/dev/null
docker volume rm dobby-test_data2 >/dev/null
