#!/usr/bin/env bash
# Tries recording.sh in CI: tests/pi/try.sh <image>. Another program is played by a small server, once quick and
# once slow. Neither time may anything be left, and nothing else may be touched.
set -euo pipefail

work=$(mktemp -d)
export TMPDIR="$work/tmp" DOBBY_IMAGE=$1 DOBBY_REPOSITORY="file://$PWD" VERBOSE=1
mkdir "$TMPDIR"
server=
git tag --force test-0 >/dev/null
trap 'kill "$server" 2>/dev/null; git tag --delete test-0 >/dev/null; rm -rf "$work"' EXIT

# Slow while the file is there.
python3 - "$work/slow" <<'PYTHON' &
import http.server, os, sys, time

class Answer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if os.path.exists(sys.argv[1]):
            time.sleep(4)
        self.send_response(200 if self.path == "/healthz" else 404)
        self.end_headers()

    def log_message(self, *_):
        pass

http.server.ThreadingHTTPServer(("127.0.0.1", 8099), Answer).serve_forever()
PYTHON
server=$!
until curl -fsS http://127.0.0.1:8099/healthz 2>/dev/null; do sleep 0.2; done

everything() {
  docker ps --all --quiet --no-trunc | sort
  docker volume ls --quiet | sort
  docker network ls --quiet --no-trunc | sort
  docker image ls --quiet --no-trunc | sort
  ls -A "$TMPDIR"
}
says() { grep -qE -- "$1" "$work/said" || { echo "::error::it doesn't say: $1"; exit 1; }; }

echo "== it deletes only the folder that it made, and otherwise nothing"
sed '/^main; exit$/d' tests/pi/recording.sh >"$work/functions"
# As a run that ends after $1 happened. Docker only writes down what it is asked.
clean_after() {
  rm -rf "$work/asked" "$TMPDIR"
  mkdir -p "$TMPDIR/precious"
  echo kept >"$TMPDIR/precious/file"
  HAPPENED=$1 ASKED="$work/asked" sh -c '. "$1"
    docker() {
      echo "$*" >>"$ASKED"
      case $1 in ps) echo 0123456789ab ;; volume | network) [ "$2" != inspect ] ;; esac
    }
    HAD_IMAGE=no IMAGE=example.org/made-up:1
    make_the_folder
    eval "$HAPPENED"
    clean' try "$work/functions" >"$work/said" 2>&1 || true
  cat "$work/said"
  [ "$(cat "$TMPDIR/precious/file")" = kept ] || { echo "::error::it deleted something else after: $1"; exit 1; }
}
# shellcheck disable=SC2016 # for the shell above
for happened in 'FOLDER=' 'unset FOLDER' 'MADE=' 'ROOT=' 'FOLDER=/' 'FOLDER=$ROOT' 'FOLDER=$ROOT/precious' \
  'FOLDER=$ROOT/$PROJECT.' 'FOLDER=$FOLDER/../precious' 'FOLDER=$FOLDER/' \
  'rmdir "$FOLDER"; ln -s "$ROOT/precious" "$FOLDER"' 'mv "$FOLDER" "$ROOT/moved"; mkdir "$FOLDER"'; do
  echo "after: $happened"
  clean_after "$happened"
  says 'nothing was deleted'
  if grep -w rm "$work/asked"; then echo "::error::it asked Docker to delete something"; exit 1; fi
done
clean_after :
[ "$(ls -A "$TMPDIR")" = precious ] || { echo "::error::its folder is left"; exit 1; }
[ "$(grep -w rm "$work/asked" | sort -u)" = 'image rm example.org/made-up:1
network rm dobby-test_default
rm --force 0123456789ab
volume rm dobby-test_data
volume rm dobby-test_tunnel' ] || { cat "$work/asked"; echo "::error::it asked Docker for something else"; exit 1; }
rm -r "$TMPDIR/precious"

echo "== it leaves alone what is there already, also with its own name"
docker volume create dobby-test_data >/dev/null
if sh tests/pi/recording.sh test-0 http://127.0.0.1:8099 >"$work/said" 2>&1; then echo "::error::it went on"; exit 1; fi
says 'is here already. It was left alone'
docker volume inspect dobby-test_data >/dev/null
docker volume rm dobby-test_data >/dev/null

# Of others, with names that are nearly the same. They have to be there at the end.
docker volume create dobby-test_data2 >/dev/null
docker network create dobby-test_default2 >/dev/null
docker create --name dobby-test-dobby-run-0 --label com.docker.compose.project=dobby-test2 \
  --label com.docker.compose.project.working_dir=/srv/dobby-test/dobby "$DOBBY_IMAGE" >/dev/null
before=$(everything)

echo "== it measures, and leaves nothing"
sh tests/pi/recording.sh test-0 http://127.0.0.1:8099/ 2>"$work/docker" | tee "$work/said" ||
  { cat "$work/docker"; echo "::error::it failed"; exit 1; }
says '^  ready, the first time after the download: [0-9.]+ s'
says '^  ready, once more: [0-9.]+ s'
says '^  Landlock: yes'
says 'heard a made-up sound and ended'
says '^  of each, for the container alone: [0-9.]+ s'
# The model alone has 600 MB in files.
says '^Most memory .*: ([5-9][0-9]{2}|1[0-9]{3}) MB'
says '^  during the download: slowest 0\.'
says '^  while the speech program worked: slowest 0\.'
says '^Everything of this test is removed'
[ "$(everything)" = "$before" ] || { echo "::error::something is left or gone"; exit 1; }
if grep -F -e "$(hostname)" -e 127.0.0.1 -e "$HOME" "$work/said"; then echo "::error::it names this machine"; exit 1; fi

echo "== it stops when the other program gets slow"
(sleep 20; touch "$work/slow") &
# What Compose writes on a container is what the script looks for.
(
  until docker ps --quiet --filter label=com.docker.compose.project=dobby-test | grep -q .; do sleep 0.2; done
  docker ps --filter label=com.docker.compose.project=dobby-test \
    --format '{{.Label "com.docker.compose.project.working_dir"}}' >"$work/label"
) &
if sh tests/pi/recording.sh test-0 http://127.0.0.1:8099 >"$work/said" 2>/dev/null; then echo "::error::it went on"; exit 1; fi
cat "$work/said"
says 'took more than 3 seconds 3 times'
says '^Everything of this test is removed'
[ "$(everything)" = "$before" ] || { echo "::error::something is left or gone"; exit 1; }
grep -qE "^$TMPDIR/dobby-test\.[A-Za-z0-9]{8}/dobby$" "$work/label" || { cat "$work/label"; echo "::error::another label"; exit 1; }

docker rm --volumes dobby-test-dobby-run-0 >/dev/null
docker network rm dobby-test_default2 >/dev/null
docker volume rm dobby-test_data2 >/dev/null
