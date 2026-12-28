#!/bin/sh
# Tries on a real machine, such as a Raspberry Pi, whether Dobby could record a meeting there, and what that
# costs. It takes about 15 minutes, most of it for the download of the speech model:
#
#   sh recording.sh <test-1> <http://localhost:3000>
#
# The first is the tag of a test image. The second is the address of a program on this machine that has to stay
# quick meanwhile: this asks for its /healthz every second, and stops by itself when that takes too long.
#
# All of it is in a folder and a Compose project of its own. Nothing connects to Discord, no port is opened, and
# no sudo is needed. Afterwards everything is removed, also after Ctrl+C. What it prints names neither the
# machine nor the address. With VERBOSE=1 it also shows what Docker says, which can.
set -eu
export LC_ALL=C

PROJECT=dobby-test
# As Compose names them.
VOLUMES="${PROJECT}_data ${PROJECT}_tunnel"
NETWORK=${PROJECT}_default
TAG=${1:-}
ADDRESS=${2:-}
REPOSITORY=${DOBBY_REPOSITORY:-https://github.com/cseed-org/dobby.git}
IMAGE=${DOBBY_IMAGE:-ghcr.io/cseed-org/dobby:$TAG}
# In seconds, and how often.
TOO_LONG=3
TOO_OFTEN=3

ROOT=
FOLDER=
# Which folder that is for the disk, however it is named.
MADE=
WORK=
WATCHERS=
HAD_IMAGE=yes

say() { printf '%s\n' "$*"; }
fail() { say "Stopped: $*"; exit 1; }

# Only what this run started: no other has this folder.
# shellcheck disable=SC2329 # clean uses it
our_containers() {
  docker ps --all --quiet --no-trunc --filter "label=com.docker.compose.project.working_dir=${FOLDER:?}/dobby"
}

# Whether something of this name is on the machine, from whomever.
is_there() {
  [ -n "$(docker ps --all --quiet --filter "label=com.docker.compose.project=$PROJECT")" ] && return
  for volume in $VOLUMES; do docker volume inspect "$volume" >/dev/null 2>&1 && return; done
  docker network inspect "$NETWORK" >/dev/null 2>&1
}

make_the_folder() {
  # Without links in it, and as Docker will name it.
  ROOT=$(cd "${TMPDIR:-/tmp}" && pwd -P)
  FOLDER=$(mktemp -d "${ROOT:?}/$PROJECT.XXXXXXXX")
  MADE=$(stat -c %d:%i "$FOLDER")
}

# Whether FOLDER is still the one that this run made. Nothing is deleted without this.
# shellcheck disable=SC2329 # clean uses it
is_our_folder() {
  [ -n "${ROOT:-}" ] && [ -n "${FOLDER:-}" ] && [ -n "${MADE:-}" ] || return 1
  random=${FOLDER#"$ROOT/$PROJECT."}
  # Also when nothing was cut off, because then there is a / in it.
  case $random in '' | *[!A-Za-z0-9]*) return 1 ;; esac
  # shellcheck disable=SC3067 # -O works in the sh of all these systems
  [ ! -L "$FOLDER" ] && [ -d "$FOLDER" ] && [ -O "$FOLDER" ] && [ "$(stat -c %d:%i "$FOLDER")" = "$MADE" ]
}

# With everything that it started, such as a download.
# shellcheck disable=SC2329 # clean uses it
end() {
  [ "$1" -gt 1 ] || return 0
  children=$(pgrep -P "$1")
  kill "$1" 2>/dev/null
  for child in $children; do end "$child"; done
}

# shellcheck disable=SC2329 # the trap runs it
clean() {
  result=$?
  # The terminal may be gone, and whatever fails here, the rest still has to go.
  set +e
  trap '' HUP INT TERM PIPE
  cd /
  for process in $WORK $WATCHERS; do end "$process"; done
  if ! is_our_folder; then
    say "The folder of this test isn't the one that it made, so nothing was deleted."
    say "Look for $PROJECT in: docker ps -a, docker volume ls, docker network ls, and the folder for temporary files"
    exit 1
  fi
  [ ! -e "$FOLDER/slow" ] || say "Stopped: the other program took more than $TOO_LONG seconds $TOO_OFTEN times."
  # Twice, because Docker may just be starting one.
  for _ in 1 2; do
    for container in $(our_containers); do docker rm --force "${container:?}" >/dev/null 2>&1; done
    sleep 1
  done
  # By their whole names. None of them was there when this began, or it would not have.
  docker network rm "${NETWORK:?}" >/dev/null 2>&1
  for volume in $VOLUMES; do docker volume rm "${volume:?}" >/dev/null 2>&1; done
  [ "$HAD_IMAGE" = yes ] || docker image rm "${IMAGE:?}" >/dev/null 2>&1
  left=$(our_containers)
  rm -rf --one-file-system -- "${FOLDER:?}"
  if [ -n "$left" ] || is_there || [ -e "$FOLDER" ]; then
    say "Not all of it could be removed. Look for $PROJECT in: docker ps -a, docker volume ls, docker network ls"
    result=1
  else
    say "Everything of this test is removed."
  fi
  exit "$result"
}

# In the background, because the shell would otherwise wait for its end before it stops.
attend() {
  WORK=$!
  ended=0
  wait "$WORK" || ended=$?
  WORK=
  return "$ended"
}

# In hundredths of a second since the machine started. The clock may be set meanwhile, and this never is.
now() {
  read -r up _ </proc/uptime
  echo "${up%.*}${up#*.}"
}
seconds() { awk -v hundredths="$1" 'BEGIN { printf "%.1f", hundredths / 100 }'; }

ask() { curl --silent --fail --output /dev/null --max-time 10 --write-out '%{time_total}' "$ADDRESS/healthz"; }

# No answer counts as the slowest one.
watch_the_other() {
  slow=0
  while :; do
    took=$(ask) || took=10
    echo "$(cat "$FOLDER/part") $took" >>"$FOLDER/answers"
    if awk -v took="$took" -v most="$TOO_LONG" 'BEGIN { exit !(took > most) }'; then slow=$((slow + 1)); fi
    if [ "$slow" -ge "$TOO_OFTEN" ]; then
      touch "$FOLDER/slow"
      kill -TERM $$
      return
    fi
    sleep 1
  done
}

answers() {
  awk -v part="$1" '$1 == part { print $2 }' "$FOLDER/answers" | sort -n | awk -v part="$2" '
    { took[NR] = $1 }
    END { if (NR) printf "  %s: slowest %.3f s, median %.3f s, of %d\n", part, took[NR], took[int((NR + 1) / 2)], NR }'
}

# The most memory that Dobby and the speech program had, in kB: what the kernel remembers of each process.
watch_the_memory() {
  most=0
  while :; do
    sum=0
    for container in $(docker ps --quiet --filter "label=com.docker.compose.project=$PROJECT"); do
      for process in $(docker top "$container" -eo pid 2>/dev/null | tail -n +2); do
        had=$(awk '$1 == "VmHWM:" { print $2 }' "/proc/$process/status" 2>/dev/null) || had=
        sum=$((sum + ${had:-0}))
      done
    done
    if [ "$sum" -gt "$most" ]; then
      most=$sum
      echo "$most" >"$FOLDER/memory"
    fi
    sleep 0.3
  done
}

throttled() {
  said=$(vcgencmd get_throttled 2>/dev/null) || said=$(cat /sys/devices/platform/soc*/soc*:firmware/get_throttled 2>/dev/null) || said=
  said=${said#*=}
  said=${said#0x}
  case $said in '' | *[!0-9a-fA-F]*) echo "throttling not known"; return ;; esac
  bits=$((0x$said))
  if [ $((bits & 0xF)) -ne 0 ]; then now=yes; else now=no; fi
  if [ $((bits & 0xF0000)) -ne 0 ]; then before=yes; else before=no; fi
  echo "throttled now: $now, since this machine started: $before"
}

state() {
  heat=$(cat /sys/class/thermal/thermal_zone*/temp 2>/dev/null | sort -n | tail -n 1)
  if [ -n "$heat" ]; then heat="$((heat / 1000)) °C"; else heat="temperature not known"; fi
  say "$1: load $(cut -d ' ' -f 1-3 /proc/loadavg), $heat, $(throttled)"
}

swap() {
  found=none
  while read -r device _; do
    case $device in
      Filename) ;;
      /dev/zram*)
        backing=/sys/block/${device#/dev/}/backing_dev
        if [ -e "$backing" ] && [ "$(cat "$backing")" != none ]; then echo "on a disk"; return; fi
        found="only in memory"
        ;;
      *) echo "on a disk"; return ;;
    esac
  done </proc/swaps
  echo "$found"
}

# Starts the speech program as a recording does. $1 is the model's folder, and $2 names the files with the answer.
start_speech() {
  now >"$FOLDER/$2.begun"
  {
    printf '{"version":3,"model":"%s"}\n' "$1"
    # A moment longer, so that its memory is seen. Then the end of the recording.
    while [ ! -e "$FOLDER/$2.ready" ] && [ ! -e "$FOLDER/$2.ended" ]; do sleep 0.2; done
    sleep 2
    printf '\0\0\0\0'
  } | docker compose run --rm -T --entrypoint /usr/local/bin/dobby-transcribe dobby 2>&3 | {
    while IFS= read -r line; do
      printf '%s\n' "$line" >>"$FOLDER/$2.said"
      case $line in *'"ready"'*) now >"$FOLDER/$2.ready" ;; esac
    done
    now >"$FOLDER/$2.ended"
  }
}
took() { seconds $(($(cat "$FOLDER/$1.$2") - $(cat "$FOLDER/$1.begun"))); }

main() {
  case $TAG in test-[0-9]*) ;; *) say "sh recording.sh <test-1> <http://localhost:3000>"; exit 2 ;; esac
  case $ADDRESS in http://* | https://*) ADDRESS=${ADDRESS%/} ;; *) say "The second is an address: http://localhost:3000"; exit 2 ;; esac
  for program in docker git curl; do
    command -v "$program" >/dev/null || fail "$program is missing."
  done
  # As this login's Docker is reached. With it set, ./dobby never takes sudo.
  DOCKER_HOST=${DOCKER_HOST:-$(docker context inspect --format '{{.Endpoints.docker.Host}}')}
  export DOCKER_HOST
  docker info >/dev/null 2>&1 || fail "this login can't use Docker."
  if is_there; then fail "something named $PROJECT is here already. It was left alone."; fi
  ask >/dev/null || fail "the other program doesn't answer at /healthz."
  if [ "${VERBOSE:-}" = 1 ]; then exec 3>&2; else exec 3>/dev/null; fi

  # Nothing of another Dobby counts here.
  unset COMPOSE_FILE COMPOSE_PROFILES COMPOSE_ENV_FILES DOBBY_PORT DOBBY_MEMORY DOBBY_MEMLOCK DOBBY_CPUS DOBBY_CPU_SHARES
  export COMPOSE_PROJECT_NAME="$PROJECT" DOBBY_IMAGE="$IMAGE"
  make_the_folder
  trap clean EXIT
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 141' PIPE
  trap 'exit 143' TERM
  docker image inspect "$IMAGE" >/dev/null 2>&1 || HAD_IMAGE=no

  say "Before"
  state "  this machine"
  say "  swap: $(swap)"
  echo before >"$FOLDER/part"
  watch_the_other &
  WATCHERS=$!
  sleep 15 &
  attend

  say "Dobby $TAG"
  echo download >"$FOLDER/part"
  git clone --quiet --depth 1 --branch "$TAG" "$REPOSITORY" "$FOLDER/dobby" 2>&3 &
  attend || fail "its files can't be downloaded."
  cd "$FOLDER/dobby"
  [ "$(docker compose config 2>&3 | sed -n 's/^name: //p')" = "$PROJECT" ] || fail "Compose would not keep this apart."
  begun=$(now)
  ./dobby pull 2>&3 >&3 &
  attend || fail "its image can't be downloaded."
  say "  image here after $(seconds $(($(now) - begun))) s"

  begun=$(now)
  echo y >"$FOLDER/yes"
  ./dobby setup speech <"$FOLDER/yes" >"$FOLDER/setup" 2>&3 &
  attend || { cat "$FOLDER/setup"; fail "the speech model can't be installed."; }
  say "  speech model downloaded, checked and unpacked after $(seconds $(($(now) - begun))) s"

  say "The speech program"
  echo speech >"$FOLDER/part"
  watch_the_memory &
  WATCHERS="$WATCHERS $!"
  # Without a model it ends at once, so this is the time for the container.
  start_speech /nowhere empty &
  attend || true
  for time in first second; do
    start_speech /data/speech/parakeet-v2 "$time" &
    attend || true
    [ -e "$FOLDER/$time.ready" ] || { cat "$FOLDER/$time.said" 2>/dev/null || true; fail "it doesn't get ready."; }
  done
  say "  ready, the first time after the download: $(took first ready) s"
  say "  ready, once more: $(took second ready) s"
  say "  of each, for the container alone: $(took empty ended) s"
  case $(cat "$FOLDER/first.said") in *'"has_landlock":true'*) say "  Landlock: yes" ;; *) say "  Landlock: no" ;; esac
  state "  this machine"

  say "./dobby doctor speech"
  begun=$(now)
  doctor=0
  ./dobby doctor speech >"$FOLDER/doctor" 2>&3 &
  attend || doctor=$?
  cat "$FOLDER/doctor"
  grep -q '^[A-Za-z]*  *speech ' "$FOLDER/doctor" || fail "doctor said nothing about speech."
  say "  after $(seconds $(($(now) - begun))) s"
  [ "$doctor" -eq 0 ] || say "  Something is BROKEN: Dobby would not record here yet."

  say "Most memory of Dobby and the speech program: $(($(cat "$FOLDER/memory") / 1024)) MB"
  say "  That is with the model loaded. Nobody speaks in this test, and with speech it is about 1300 MB."
  say "How long the other program took to answer"
  answers before "before"
  answers download "during the download"
  answers speech "while the speech program worked"
  state "After"
  say "swap: $(swap)"
}

main; exit
