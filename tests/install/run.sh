#!/bin/bash
# Installs Dobby with install.sh on a clean Debian, in a container with a Docker of its own.
#   tests/install/run.sh IMAGE     an image that was built from this folder
# It needs Docker and the internet: Docker's own packages are really installed.
set -euo pipefail
cd "$(dirname "$0")/../.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
docker save "$1" -o "$work/image.tar"

# These files as two releases, the second with a later version.
version=$(sed -n 's/^VERSION=\([0-9.]*\) .*/\1/p' install.sh)
mkdir "$work/files"
cp -R install.sh dobby compose.yaml docs "$work/files/"
release() {
  git -C "$work/files" add --all
  git -C "$work/files" update-index --chmod=+x dobby
  git -C "$work/files" -c user.name=Test -c user.email=test@example.org commit --quiet --message "$1"
  git -C "$work/files" tag "v$1"
}
git -C "$work/files" init --quiet
release "$version"
sed -i "s/$version/99.0.0/" "$work/files/compose.yaml" "$work/files/install.sh"
# With a tunnel that nobody can download.
sed -i "s|cloudflared:[0-9.]*@sha256:[0-9a-f]*|cloudflared:99.0.0@sha256:$(printf '%064d' 0)|" "$work/files/compose.yaml"
release 99.0.0
git clone --quiet --bare "$work/files" "$work/dobby.git"
cp install.sh tests/install/inside.sh "$work/"
chmod -R a+rX "$work"

# Privileged for the Docker inside. The volume is that Docker's, and goes with the container.
docker run --rm --privileged --volume /var/lib/docker --volume "$work:/work:ro" \
  --env "VERSION=$version" --env "IMAGE=$1" debian:trixie bash /work/inside.sh
