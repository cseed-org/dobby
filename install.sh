#!/bin/sh
# Installs Dobby on Raspberry Pi OS, Debian or Ubuntu (64-bit). Run it again whenever it stopped: it goes on
# where it was, and changes nothing twice. By hand: docs/install.md
#
#   sh install.sh         asks before it changes this machine
#   sh install.sh --yes   doesn't ask
#
# Nothing runs before the last line, so half a download does nothing.
set -eu

VERSION=0.1.0 # x-release-please-version
REPOSITORY=${DOBBY_REPOSITORY:-https://github.com/cseed-org/dobby.git}
GUIDE=https://github.com/cseed-org/dobby/blob/v$VERSION/docs/install.md
YES=no
STEP=
RESTART=no
ONLY_64_BIT="Dobby needs a 64-bit system, and this one is 32-bit. On a Raspberry Pi, install the 64-bit Raspberry Pi OS."
SWAP_FILE=/etc/rpi/swap.conf.d/80-dobby.conf
DOCKER_LIST=/etc/apt/sources.list.d/docker.list
DOCKER_PACKAGES="docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin"
# Says whose installation it is. Docker's guide makes a file with the same name.
MARK="# From Dobby's install.sh"

say() { printf '%s\n' "$*"; }
step() { STEP=$1; say "$1: $2"; }
# For what the person has to do first. Nothing went wrong.
stop() { STEP=; say "$*" >&2; exit 1; }

# shellcheck disable=SC2329 # the trap in main runs it
ended() {
  result=$?
  if [ "$result" -ne 0 ] && [ -n "$STEP" ]; then
    say "Stopped at \"$STEP\". What was done stays. To go on, run this script again." >&2
  fi
}

agree() {
  [ "$YES" = no ] || return 0
  [ -t 0 ] || stop "This asks before it changes the machine, so it needs someone at the keyboard. Or add --yes."
  printf '%s [Y/n]: ' "$1"
  read -r answer || answer=no
  case $answer in '' | [Yy] | [Yy][Ee][Ss]) ;; *) return 1 ;; esac
}

root() {
  if [ "$(id -u)" -eq 0 ]; then "$@"; else sudo "$@"; fi
}

docker_() {
  if [ -S /var/run/docker.sock ] && [ ! -w /var/run/docker.sock ]; then root docker "$@"; else docker "$@"; fi
}

is_installed() { dpkg-query -W -f '${Status}' "$1" 2>/dev/null | grep -q '^install ok installed$'; }

# A power cut in the middle of an installation stops every later one, until dpkg has finished it.
install_packages() {
  root dpkg --configure -a || true
  root apt-get update -q
  root apt-get install -y -q "$@"
}

# How many of Docker's packages are here, also half, and how many are whole.
count_dockers_packages() {
  here=0 whole=0 all=0
  for package in $DOCKER_PACKAGES; do
    all=$((all + 1))
    case $(dpkg-query -W -f '${Status}' "$package" 2>/dev/null) in
      'install ok installed') here=$((here + 1)) whole=$((whole + 1)) ;;
      install\ *) here=$((here + 1)) ;;
    esac
  done
}

# One value of /etc/os-release. In a shell of its own: that file also sets VERSION.
about_the_system() (
  # shellcheck source=/dev/null
  [ ! -r /etc/os-release ] || . /etc/os-release
  eval "printf '%s' \"\${$1:-unknown}\""
)

look_at_the_machine() {
  STEP="This machine"
  SYSTEM=$(about_the_system ID)
  CODENAME=$(about_the_system VERSION_CODENAME)
  name=$(about_the_system PRETTY_NAME)
  case $SYSTEM in
    debian | ubuntu) ;;
    raspbian) stop "$ONLY_64_BIT" ;;
    *) stop "This script knows Raspberry Pi OS, Debian and Ubuntu, and this is $name. By hand: $GUIDE" ;;
  esac
  ARCHITECTURE=$(dpkg --print-architecture)
  case $ARCHITECTURE in
    amd64 | arm64) ;;
    *) stop "$ONLY_64_BIT" ;;
  esac
  if [ "$(id -u)" -ne 0 ] && ! command -v sudo >/dev/null; then
    stop "This needs sudo, or run it as root."
  fi
  step "This machine" "$name, $ARCHITECTURE"
}

install_tools() {
  missing=
  command -v git >/dev/null || missing="$missing git"
  command -v curl >/dev/null || missing="$missing curl"
  [ -e /etc/ssl/certs/ca-certificates.crt ] || missing="$missing ca-certificates"
  if [ -z "$missing" ]; then
    step "Tools" "already there"
    return
  fi
  step "Tools" "needs$missing"
  agree "Install them?" || stop "Nothing was changed."
  # shellcheck disable=SC2086 # one word for each package
  install_packages $missing
}

install_docker() {
  STEP=Docker
  count_dockers_packages
  if [ "$here" -gt 0 ] && [ "$whole" -lt "$all" ] && grep -qsxF "$MARK" "$DOCKER_LIST"; then
    step "Docker" "its installation was broken off"
    agree "Finish it?" || stop "Dobby needs it. Nothing was changed."
    get_docker
    return
  fi
  if [ "$whole" -lt "$here" ]; then
    stop "Docker is only half installed here, and not by this script, which leaves it alone. Often this helps: sudo dpkg --configure -a && sudo apt-get install --fix-broken"
  fi
  if command -v docker >/dev/null; then
    version=$(docker compose version --short 2>/dev/null || true)
    case ${version#v} in
      [2-9].* | [1-9][0-9]*.*) step "Docker" "already there, left as it is" ;;
      *) stop "There is a Docker without Compose 2 here. This script leaves it alone. Add Compose first: $GUIDE#prepare-the-machine" ;;
    esac
    return
  fi
  for package in docker.io podman-docker containerd runc; do
    if is_installed "$package"; then
      stop "The package $package is here, which Docker's own packages would replace. This script leaves it alone. By hand: $GUIDE#prepare-the-machine"
    fi
  done
  step "Docker" "not there. Dobby runs in it"
  agree "Install it from Docker's own packages?" || stop "Dobby needs it. Nothing was changed."
  source=https://download.docker.com/linux/$SYSTEM
  curl -fsSL --retry 3 -o /dev/null "$source/dists/$CODENAME/Release" ||
    stop "Docker has no packages for $name, or can't be reached. By hand: $GUIDE#prepare-the-machine"
  get_docker
}

get_docker() {
  source=https://download.docker.com/linux/$SYSTEM
  root install -m 0755 -d /etc/apt/keyrings
  root curl -fsSL --retry 3 "$source/gpg" -o /etc/apt/keyrings/docker.asc
  root chmod a+r /etc/apt/keyrings/docker.asc
  printf '%s\n' "$MARK" "deb [arch=$ARCHITECTURE signed-by=/etc/apt/keyrings/docker.asc] $source $CODENAME stable" |
    root tee "$DOCKER_LIST" >/dev/null
  # shellcheck disable=SC2086 # one word for each package
  install_packages $DOCKER_PACKAGES
}

allow_docker() {
  [ "$(id -u)" -ne 0 ] || return 0
  person=$(id -un)
  if id -nG "$person" | tr ' ' '\n' | grep -qx docker || [ -w /var/run/docker.sock ]; then return; fi
  step "Docker without sudo" "$person may not use it yet. Whoever may is as powerful as root on this machine"
  if agree "Allow it to $person?"; then root usermod -aG docker "$person"; fi
}

swap_is_on_a_disk() {
  while read -r device _; do
    case $device in
      Filename) ;;
      /dev/zram*)
        backing=/sys/block/${device#/dev/}/backing_dev
        if [ -e "$backing" ] && [ "$(cat "$backing")" != none ]; then return 0; fi
        ;;
      *) return 0 ;;
    esac
  done </proc/swaps
  return 1
}

swap_settings() { printf '[Main]\nMechanism=zram\n'; }

keep_memory_off_the_disk() {
  if ! swap_is_on_a_disk; then
    step "Swap" "never on a disk"
    return
  fi
  step "Swap" "this machine moves memory to its disk, where a part of a recording could stay, so Dobby doesn't record"
  if is_installed rpi-swap; then
    # Compared, because a power cut can leave it empty.
    if [ "$(cat "$SWAP_FILE" 2>/dev/null)" != "$(swap_settings)" ]; then
      agree "Keep it in compressed memory instead, from the next restart on?" || return 0
      root mkdir -p "${SWAP_FILE%/*}"
      swap_settings | root tee "$SWAP_FILE" >/dev/null
    fi
    RESTART=yes
  elif is_installed dphys-swapfile; then
    if systemctl is-enabled --quiet dphys-swapfile; then
      agree "Turn it off, from the next restart on?" || return 0
      root systemctl disable dphys-swapfile
    fi
    RESTART=yes
  else
    say "Turn it off by hand before you record a meeting: $GUIDE#swap"
  fi
}

choose_a_folder() {
  STEP=Files
  # Only one's own: what is in a folder like /tmp, someone else may have put there.
  # shellcheck disable=SC3067 # -O works in the sh of all these systems
  if [ -O . ] && [ -f compose.yaml ] && [ -O compose.yaml ] && [ -f dobby ] && [ -O dobby ]; then
    FOLDER=$(pwd)
  else
    FOLDER=$HOME/dobby
  fi
  # Two Dobbys would share one name and one database. The Python version's containers have other names, and
  # may come from this same folder.
  other=$(docker_ ps -a --filter label=com.docker.compose.project=dobby \
    --format '{{.Label "com.docker.compose.project.working_dir"}}|{{.Label "com.docker.compose.service"}}' |
    grep -vxF -e "$FOLDER|dobby" -e "$FOLDER|tunnel" | sed 's/|[^|]*$//' | sort -u)
  if [ -n "$other" ]; then
    stop "There already is a Dobby on this machine, in $other. It is left alone. If it is the Python version, remove its containers first, also when it is stopped: $GUIDE#move-from-the-python-version"
  fi
  if command -v systemctl >/dev/null &&
    { systemctl is-enabled --quiet dobby-update.timer || systemctl is-active --quiet dobby-update.timer; } 2>/dev/null; then
    stop "The Python version's update timer is on, and would start the old bot again. Turn it off, and run this again: sudo systemctl disable --now dobby-update.timer"
  fi
}

get_the_files() {
  if [ -e "$FOLDER" ]; then
    if [ ! -f "$FOLDER/compose.yaml" ] || [ ! -f "$FOLDER/dobby" ]; then
      stop "$FOLDER is there, and isn't this Dobby. It is left alone. Move it away, and run this again."
    fi
    here=$(git -C "$FOLDER" describe --tags --exact-match 2>/dev/null || echo "a version of your own")
    step "Files" "already in $FOLDER, $here"
    [ "$here" = "v$VERSION" ] || say "This script is for v$VERSION. To change the version: $FOLDER/dobby update"
    return
  fi
  if docker_ volume inspect dobby_data >/dev/null 2>&1; then
    step "Files" "the data of an earlier Dobby is still here, and this one goes on with it"
    agree "Is that right?" || stop "Nothing was changed. How to delete it: $GUIDE#uninstall"
  fi
  step "Files" "getting v$VERSION into $FOLDER"
  rm -rf "$FOLDER.unfinished"
  git -c advice.detachedHead=false clone --quiet --depth 1 --branch "v$VERSION" "$REPOSITORY" "$FOLDER.unfinished"
  mv "$FOLDER.unfinished" "$FOLDER"
}

is_running() { [ -n "$(docker_ compose ps -q --status running dobby)" ]; }

is_taken() {
  hex=$(printf '%04X' "$1")
  # The local address, in every state that listens.
  awk -v hex="$hex" '$4 == "0A" && $2 ~ ":" hex "$" { found = 1 } END { exit !found }' /proc/net/tcp /proc/net/tcp6 2>/dev/null
}

choose_a_port() {
  if [ -f .env ] && grep -q '^DOBBY_PORT=' .env; then return; fi
  if [ -n "${DOBBY_PORT:-}" ]; then
    # Kept, because the next terminal doesn't know it.
    echo "DOBBY_PORT=$DOBBY_PORT" >>.env
    return
  fi
  port=8080
  while is_taken "$port"; do port=$((port + 1)); done
  [ "$port" -ne 8080 ] || return 0
  echo "DOBBY_PORT=$port" >>.env
  step "Port" "8080 is in use, so Dobby takes $port. Use that one for its page"
}

set_up_and_start() {
  cd "$FOLDER"
  if is_running; then
    step "Dobby" "already runs. ./dobby setup changes its settings"
  else
    choose_a_port
    step "Download" "Dobby's image"
    ./dobby pull
    step "Setup" "you can stop with Ctrl+C, and run this script again"
    ./dobby setup
    step "Start" "Dobby starts now, and by itself after every restart of this machine"
    ./dobby start
  fi
  step "Check" "every part"
  ./dobby doctor || say "Something above is BROKEN. Fix it, then run: cd $FOLDER && ./dobby doctor"
}

finish() {
  STEP=
  say ""
  say "Dobby is installed in $FOLDER. There, ./dobby help lists what you can do."
  [ "$RESTART" = yes ] || return 0
  say "One thing is left: restart this machine, so that no memory goes to its disk. Dobby starts by itself."
  # Not with --yes: nobody expects a script to restart the machine.
  if [ "$YES" = no ] && agree "Restart now?"; then root reboot; fi
}

main() {
  case ${1:-} in
    '') ;;
    --yes) YES=yes ;;
    *) say "sh install.sh [--yes]"; exit 2 ;;
  esac
  trap ended EXIT
  trap 'exit 130' INT TERM
  look_at_the_machine
  install_tools
  install_docker
  allow_docker
  keep_memory_off_the_disk
  choose_a_folder
  get_the_files
  set_up_and_start
  finish
}

main "$@"; exit
