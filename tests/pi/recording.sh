#!/bin/sh
# Tries on a real machine, such as a Raspberry Pi, whether Dobby could record a meeting there, and what that
# costs. It takes about 15 minutes, most of it for the download of the speech model, and never more than 25:
#
#   sh recording.sh <test-1> <http://localhost:8080/health> [--remove-image]
#
# The first is the tag of a test image. If that image is on this machine already, it isn't downloaded, and it
# stays, unless --remove-image says otherwise. The second is the whole address of something that has to stay quick meanwhile, and that answers with 200. This asks for
# exactly that every second, and stops by itself when it takes too long.
#
# All of it is in a folder and a Compose project of its own. Nothing connects to Discord, no port is opened, and
# no sudo is needed. Afterwards everything is removed, also after Ctrl+C. If something couldn't be, the last line
# names it. What it prints names neither the machine nor the address. With VERBOSE=1 it also shows what Docker
# says, which can.
set -eu
export LC_ALL=C

PROJECT=dobby-test
# As Compose names them.
VOLUMES="${PROJECT}_data ${PROJECT}_tunnel"
NETWORK=${PROJECT}_default
TAG=${1:-}
ADDRESS=${2:-}
OPTION=${3:-}
OFFICIAL=ghcr.io/cseed-org/dobby
REPOSITORY=${DOBBY_REPOSITORY:-https://github.com/cseed-org/dobby.git}
IMAGE=${DOBBY_IMAGE:-$OFFICIAL:$TAG}
# In seconds: an answer that is quick, one that is too slow, and how many of those end the test.
QUICK=1
TOO_LONG=3
TOO_OFTEN=3
# In seconds, together 25 minutes: for the test, and then for removing it. CI takes less.
LIMIT=${DOBBY_TEST_LIMIT:-1320}
CLEANING=${DOBBY_TEST_CLEANING:-120}
# In kB. For the model while it is loaded, for the model on the disk while it is unpacked, and for the image.
MEMORY=1800000
DISK=1600000
IMAGE_DISK=500000

ROOT=
FOLDER=
# Which folder that is for the disk, however it is named.
MADE=
WORK=
WATCHERS=
HAD_IMAGE=yes
# Whether it is removed at the end.
IMAGE_GOES=no
# When removing has to be done.
UNTIL=

say() { printf '%s\n' "$*"; }
fail() { say "Stopped: $*"; exit 1; }

# In hundredths of a second since the machine started. The clock may be set meanwhile, and this never is.
now() {
  read -r up _ </proc/uptime
  echo "${up%.*}${up#*.}"
}
seconds() { awk -v hundredths="$1" 'BEGIN { printf "%.1f", hundredths / 100 }'; }

# Docker may hang. For what the shell waits for itself.
limited() {
  most=20
  if [ -n "$UNTIL" ]; then
    rest=$(((UNTIL - $(now)) / 100))
    [ "$rest" -gt 0 ] || return 124
    [ "$rest" -ge "$most" ] || most=$rest
  fi
  timeout -k 2 "$most" "$@"
}

# Only what this run started: no other has this folder. $1 is what to say of each.
our_containers() {
  limited docker ps --all --no-trunc --filter "label=com.docker.compose.project.working_dir=${FOLDER:?}/dobby" --format "$1"
}

# Whether there is one with exactly this name, from whomever. No answer counts as yes.
is_there() {
  case $1 in
    image) listed=$(limited docker image ls --format '{{.Repository}}:{{.Tag}}' 2>/dev/null) || return 0 ;;
    *) listed=$(limited docker "$1" ls --format '{{.Name}}' 2>/dev/null) || return 0 ;;
  esac
  printf '%s\n' "$listed" | grep -qxF -- "$2"
}

is_something_there() {
  found=$(limited docker ps --all --quiet --filter "label=com.docker.compose.project=$PROJECT" 2>/dev/null) || return 0
  [ -z "$found" ] || return 0
  for volume in $VOLUMES; do if is_there volume "$volume"; then return 0; fi; done
  is_there network "$NETWORK"
}

make_the_folder() {
  FOLDER=$(mktemp -d "${ROOT:?}/$PROJECT.XXXXXXXX")
  MADE=$(stat -c %d:%i "$FOLDER")
}

# Whether FOLDER is still the one that this run made. Nothing is deleted without this.
# shellcheck disable=SC2329 # the trap runs it
is_our_folder() {
  [ -n "${ROOT:-}" ] && [ -n "${FOLDER:-}" ] && [ -n "${MADE:-}" ] || return 1
  random=${FOLDER#"$ROOT/$PROJECT."}
  # Also when nothing was cut off, because then there is a / in it.
  case $random in '' | *[!A-Za-z0-9]*) return 1 ;; esac
  # shellcheck disable=SC3067 # -O works in the sh of all these systems
  [ ! -L "$FOLDER" ] && [ -d "$FOLDER" ] && [ -O "$FOLDER" ] && [ "$(stat -c %d:%i "$FOLDER")" = "$MADE" ]
}

# With everything that it started, such as a download.
# shellcheck disable=SC2329 # the trap runs it
end() {
  [ "$1" -gt 1 ] || return 0
  children=$(pgrep -P "$1")
  kill "$1" 2>/dev/null
  for child in $children; do end "$child"; done
}

# What is still there, each with its whole name.
# shellcheck disable=SC2329 # the trap runs it
left_over() {
  if names=$(our_containers '{{.Names}}' 2>/dev/null); then
    for name in $names; do printf ', container %s' "$name"; done
  else
    printf ', each container that begins with %s-dobby-run-' "$PROJECT"
  fi
  if is_there network "$NETWORK"; then printf ', network %s' "$NETWORK"; fi
  for volume in $VOLUMES; do if is_there volume "$volume"; then printf ', volume %s' "$volume"; fi; done
  if [ "$IMAGE_GOES" = yes ] && is_there image "$IMAGE"; then printf ', image %s' "$IMAGE"; fi
  if [ -e "$FOLDER" ]; then printf ', folder for temporary files %s' "${FOLDER##*/}"; fi
}

# shellcheck disable=SC2329 # the trap runs it
clean() {
  result=$?
  # The terminal may be gone, and whatever fails here, the rest still has to go.
  set +e
  trap '' HUP INT TERM PIPE USR1 USR2
  UNTIL=$(($(now) + CLEANING * 100))
  cd /
  for process in $WORK $WATCHERS; do end "$process"; done
  if ! is_our_folder; then
    say "The folder of this test isn't the one that it made, so nothing was deleted."
    say "LEFT, look for them: containers that begin with $PROJECT-dobby-run-, network $NETWORK, volumes $VOLUMES"
    exit 1
  fi
  # Twice, because Docker may just be starting one.
  for _ in 1 2; do
    for container in $(our_containers '{{.ID}}' 2>/dev/null); do limited docker rm --force "${container:?}" >/dev/null 2>&1; done
    sleep 1
  done
  # By their whole names. None of them was there when this began, or it would not have.
  limited docker network rm "${NETWORK:?}" >/dev/null 2>&1
  for volume in $VOLUMES; do limited docker volume rm "${volume:?}" >/dev/null 2>&1; done
  [ "$IMAGE_GOES" = no ] || limited docker image rm "${IMAGE:?}" >/dev/null 2>&1
  timeout -k 2 20 rm -rf --one-file-system -- "${FOLDER:?}"
  left=$(left_over)
  if [ -n "$left" ]; then
    say "LEFT, remove it by hand:${left#,}"
    exit 1
  fi
  [ "$IMAGE_GOES" = yes ] || say "The image $IMAGE was here before, and stays."
  say "Everything of this test is removed."
  exit "$result"
}

# Without waiting for the shell to reap it.
is_running() {
  { read -r about <"/proc/$1/stat"; } 2>/dev/null || return 1
  case $about in *') Z '*) return 1 ;; esac
}

# In the background, because the shell would otherwise wait for its end before it stops. Without one of its
# watchers the test doesn't go on, whatever ended it.
attend() {
  WORK=$!
  while is_running "$WORK"; do
    for watcher in $WATCHERS; do
      is_running "$watcher" || fail "one of its own watchers ended, so nobody would see that something gets slow."
    done
    sleep 0.5
  done
  ended=0
  wait "$WORK" || ended=$?
  WORK=
  return "$ended"
}

# Nothing of this login's settings for curl counts, and the address is asked as it is.
ask() {
  answer=$(curl -q --silent --globoff --noproxy '*' --output /dev/null --max-time 10 --write-out '%{http_code} %{time_total}' "$ADDRESS") || return 1
  [ "${answer% *}" = 200 ] || return 1
  echo "${answer#* }"
}
is_over() { awk -v took="$1" -v most="$2" 'BEGIN { exit !(took > most) }'; }

# No answer counts as the slowest one. It says so with a signal, because the disk may be full.
watch_the_other() {
  slow=0
  while :; do
    took=$(ask) || took=10
    { echo "$(cat "$FOLDER/part") $took" >>"$FOLDER/answers"; } 2>/dev/null || true
    if is_over "$took" "$TOO_LONG"; then slow=$((slow + 1)); fi
    if [ "$slow" -ge "$TOO_OFTEN" ]; then
      kill -USR1 $$
      # Until it is ended with the rest.
      sleep "$LIMIT"
    fi
    sleep 1
  done
}

watch_the_time() {
  sleep "$1"
  kill -USR2 $$
  sleep "$LIMIT"
}

answers() {
  awk -v part="$1" '$1 == part { print $2 }' "$FOLDER/answers" | sort -n | awk -v part="$2" '
    { took[NR] = $1 }
    END { if (NR) printf "  %s: slowest %.3f s, median %.3f s, of %d\n", part, took[NR], took[int((NR + 1) / 2)], NR }'
}

# The most memory that Dobby and the speech program had, in kB: what the kernel remembers of each process.
watch_the_memory() {
  highest=0
  while :; do
    sum=0
    for container in $(our_containers '{{.ID}}' 2>/dev/null); do
      for process in $(limited docker top "$container" -eo pid 2>/dev/null | tail -n +2); do
        had=$(awk '$1 == "VmHWM:" { print $2 }' "/proc/$process/status" 2>/dev/null) || had=
        sum=$((sum + ${had:-0}))
      done
    done
    if [ "$sum" -gt "$highest" ]; then
      highest=$sum
      echo "$highest" >"$FOLDER/memory"
    fi
    sleep 2
  done
}

free_memory() { awk '$1 == "MemAvailable:" { print $2 }' /proc/meminfo; }
free_disk() { df -Pk "$(limited docker info --format '{{.DockerRootDir}}')" 2>/dev/null | awk 'NR == 2 { print $4 }'; }

# Before anything is downloaded. What the system doesn't tell is no reason to refuse.
look_for_room() {
  free=$(free_memory)
  [ "${free:-$MEMORY}" -ge "$MEMORY" ] || fail "it needs $((MEMORY / 1000)) MB of free memory, and there are $((free / 1000))."
  needed=$DISK
  if [ "$HAD_IMAGE" = no ]; then needed=$((needed + IMAGE_DISK)); fi
  free=$(free_disk) || free=
  [ "${free:-$needed}" -ge "$needed" ] || fail "it needs $((needed / 1000)) MB of free disk space for Docker, and there are $((free / 1000))."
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
    sleep 5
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
  usage="sh recording.sh <test-1> <http://localhost:8080/health> [--remove-image]"
  case $TAG in test-[0-9]*) ;; *) say "$usage"; exit 2 ;; esac
  case $ADDRESS in http://?* | https://?*) ;; *) say "$usage"; exit 2 ;; esac
  case $OPTION in '') ;; --remove-image) IMAGE_GOES=yes ;; *) say "$usage"; exit 2 ;; esac
  begun=$(now)
  for program in docker git curl flock pgrep timeout; do
    command -v "$program" >/dev/null || fail "$program is missing."
  done
  # Without links in it, and as Docker will name it.
  ROOT=$(cd "${TMPDIR:-/tmp}" && pwd -P)
  # For as long as this runs. It locks the folder itself, so no file is left.
  exec 9<"$ROOT"
  flock -n 9 || fail "another one runs already."
  # As this login's Docker is reached. With it set, ./dobby never takes sudo.
  DOCKER_HOST=${DOCKER_HOST:-$(limited docker context inspect --format '{{.Endpoints.docker.Host}}')}
  export DOCKER_HOST
  limited docker info >/dev/null 2>&1 || fail "this login can't use Docker, or Docker doesn't answer."
  if is_something_there; then fail "something named $PROJECT is here already. It was left alone."; fi
  for _ in 1 2 3; do
    took=$(ask) || fail "the address doesn't answer with 200. Give all of it, also the path."
    if is_over "$took" "$QUICK"; then fail "the address takes more than $QUICK second already."; fi
  done
  if ! is_there image "$IMAGE"; then HAD_IMAGE=no IMAGE_GOES=yes; fi
  look_for_room
  if [ "${VERBOSE:-}" = 1 ]; then exec 3>&2; else exec 3>/dev/null; fi

  # Nothing of another Dobby counts here.
  unset COMPOSE_FILE COMPOSE_PROFILES COMPOSE_ENV_FILES DOBBY_PORT DOBBY_MEMORY DOBBY_MEMLOCK DOBBY_CPUS DOBBY_CPU_SHARES
  export COMPOSE_PROJECT_NAME="$PROJECT" DOBBY_IMAGE="$IMAGE"
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 141' PIPE
  trap 'exit 143' TERM
  trap 'fail "the address took more than $TOO_LONG seconds $TOO_OFTEN times."' USR1
  trap 'fail "it took longer than it may."' USR2
  make_the_folder
  trap clean EXIT
  echo before >"$FOLDER/part"
  watch_the_time $((LIMIT - ($(now) - begun) / 100)) &
  WATCHERS=$!
  watch_the_other &
  WATCHERS="$WATCHERS $!"

  say "Before"
  state "  this machine"
  say "  swap: $(swap)"
  sleep 15 &
  attend

  say "Dobby $TAG"
  echo download >"$FOLDER/part"
  git clone --quiet --depth 1 --branch "$TAG" "$REPOSITORY" "$FOLDER/dobby" 2>&3 &
  attend || fail "its files can't be downloaded."
  cd "$FOLDER/dobby"
  docker compose config >"$FOLDER/config" 2>&3 &
  attend || fail "Compose can't read its files."
  [ "$(sed -n 's/^name: //p' "$FOLDER/config")" = "$PROJECT" ] || fail "Compose would not keep this apart."
  if [ "$HAD_IMAGE" = yes ]; then
    case $IMAGE in
      "$OFFICIAL":*)
        built=$(limited docker image inspect --format '{{index .Config.Labels "org.opencontainers.image.revision"}}' "$IMAGE" 2>&3) || built=
        [ "$built" = "$(git rev-parse HEAD)" ] || fail "the image that is here was not built from the files of $TAG."
        ;;
    esac
    say "  the image is here already"
  else
    begun=$(now)
    ./dobby pull 2>&3 >&3 &
    attend || fail "its image can't be downloaded."
    say "  image here after $(seconds $(($(now) - begun))) s"
  fi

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
