#!/bin/bash
# The part of run.sh that runs on the clean Debian, as root. Robin is the person who installs.
set -euo pipefail

say() { printf '\n== %s\n' "$*"; }
fail() { printf 'FAILED: %s\n' "$*"; [ ! -e /tmp/said ] || cat /tmp/said; exit 1; }
set -E
trap 'fail "line $LINENO: $BASH_COMMAND"' ERR
# The output holds this.
says() { grep -qF -- "$1" /tmp/said || fail "it doesn't say: $1"; }
silent() { ! grep -qF -- "$1" /tmp/said || fail "it says: $1"; }
# As Robin, with a new login each time, without a terminal.
robin() { su - robin -c "$1" >/tmp/said 2>&1 </dev/null; }
# The same at a terminal, typing what comes in.
types() { su - robin -c "script -qec \"$1\" /dev/null" >/tmp/said 2>&1; }
refused() { if robin "$1"; then fail "it went on: $1"; fi; }
INSTALL='DOBBY_REPOSITORY=file:///srv/dobby.git sh /work/install.sh'

apt-get update -q >/dev/null
apt-get install -y -q sudo >/dev/null
useradd --create-home --shell /bin/bash robin
cp -R /work/dobby.git /srv/dobby.git
chown -R robin: /srv/dobby.git
echo 'robin ALL=(ALL) NOPASSWD: ALL' >/etc/sudoers.d/robin
git() { command git -c safe.directory='*' "$@"; }

# Limits for memory and processes work only for a Docker whose own processes are in a group of their own.
if [ -f /sys/fs/cgroup/cgroup.controllers ]; then
  mkdir -p /sys/fs/cgroup/init
  xargs -rn1 </sys/fs/cgroup/cgroup.procs >/sys/fs/cgroup/init/cgroup.procs || true
  sed -e 's/ / +/g' -e 's/^/+/' </sys/fs/cgroup/cgroup.controllers >/sys/fs/cgroup/cgroup.subtree_control
fi

# There is no systemd here to start Docker, so apt does it.
cat >/usr/local/sbin/start-docker <<'START'
#!/bin/sh
[ -x /usr/bin/dockerd ] && [ -x /usr/bin/docker ] && ! pgrep -x dockerd >/dev/null || exit 0
dockerd >/var/log/dockerd.log 2>&1 &
for _ in $(seq 60); do docker info >/dev/null 2>&1 && break; sleep 1; done
docker load --quiet --input /work/image.tar
START
chmod +x /usr/local/sbin/start-docker
apt-get install -y -q procps >/dev/null
echo 'DPkg::Post-Invoke { "/usr/local/sbin/start-docker"; };' >/etc/apt/apt.conf.d/99start-docker

say "half a download does nothing"
size=$(stat -c %s /work/install.sh)
for part in 2 3 5; do
  head -c $((size - size / part)) /work/install.sh >/tmp/half.sh
  robin 'sh /tmp/half.sh --yes' || true
  silent "This machine"
done
head -n -1 /work/install.sh >/tmp/half.sh
robin 'sh /tmp/half.sh --yes' && [ ! -s /tmp/said ] || fail "all but the last line did something"

say "it asks, and takes no for an answer"
refused "$INSTALL"
says "add --yes"
types "$INSTALL" <<<n || true
says "Nothing was changed"
[ ! -e /usr/bin/curl ] && [ ! -e /usr/bin/git ] || fail "it installed something"

say "other systems are named, and left alone"
cp /etc/os-release /tmp/os-release
cp --remove-destination /tmp/os-release /etc/os-release
sed -i 's/^ID=.*/ID=fedora/; s/^PRETTY_NAME=.*/PRETTY_NAME="Fedora"/' /etc/os-release
refused "$INSTALL --yes"
says "this is Fedora"
sed 's/^ID=.*/ID=raspbian/' /tmp/os-release >/etc/os-release
refused "$INSTALL --yes"
says "install the 64-bit Raspberry Pi OS"
cp /tmp/os-release /etc/os-release
mkdir /tmp/32bit
printf '#!/bin/sh\necho armhf\n' >/tmp/32bit/dpkg
chmod +x /tmp/32bit/dpkg
refused "PATH=/tmp/32bit:\$PATH $INSTALL --yes"
says "64-bit"

# The power went while something was installed, and apt refuses everything until that is finished.
touch /var/lib/dpkg/updates/0001
if apt-get install -y -q git >/tmp/said 2>&1; then fail "apt doesn't mind"; fi
says "dpkg --configure -a"

say "broken off while it gets Docker"
mkdir /tmp/broken
# Everything but Docker's key arrives.
printf '#!/bin/sh\ncase "$*" in */gpg*) echo half; exit 56 ;; esac\nexec /usr/bin/curl "$@"\n' >/tmp/broken/curl
chmod +x /tmp/broken/curl
echo 'Defaults secure_path="/tmp/broken:/usr/sbin:/usr/bin:/sbin:/bin"' >/etc/sudoers.d/broken
refused "$INSTALL --yes"
says 'Stopped at "Docker"'
rm /etc/sudoers.d/broken
command -v docker && fail "Docker is there"
# Then the power goes while apt works: one package is whole, and one isn't set up yet.
cat >/tmp/broken/apt-get <<'APT'
#!/bin/sh
case "$*" in *docker-compose-plugin*) ;; *) exec /usr/bin/apt-get "$@" ;; esac
/usr/bin/apt-get install -y -q docker-ce-cli
cd /tmp && /usr/bin/apt-get download -q containerd.io && dpkg --unpack containerd.io*.deb
exit 1
APT
chmod +x /tmp/broken/apt-get
rm /tmp/broken/curl
echo 'Defaults secure_path="/tmp/broken:/usr/sbin:/usr/bin:/sbin:/bin"' >/etc/sudoers.d/broken
refused "$INSTALL --yes"
says 'Stopped at "Docker"'
rm /etc/sudoers.d/broken
dpkg-query -W -f '${Status}\n' docker-ce-cli containerd.io >/tmp/said
says "install ok installed"
says "install ok unpacked"
# The same, but someone else began it.
cp /etc/apt/sources.list.d/docker.list /tmp/docker.list
sed -i '/^#/d' /etc/apt/sources.list.d/docker.list
refused "$INSTALL --yes"
says "not by this script"
[ "$(dpkg-query -W -f '${Status}' containerd.io)" = "install ok unpacked" ] || fail "it touched someone else's Docker"
cp /tmp/docker.list /etc/apt/sources.list.d/docker.list

say "then Docker, and broken off while it gets the files"
# Somebody put a Dobby where Robin happens to be.
mkdir /tmp/planted
cp /work/install.sh /tmp/planted/dobby
touch /tmp/planted/compose.yaml
refused "cd /tmp/planted && DOBBY_REPOSITORY=/work/nowhere.git sh /work/install.sh --yes"
says "its installation was broken off"
says "into /home/robin/dobby"
says 'Stopped at "Files"'
docker compose version
[[ " $(id -nG robin) " == *" docker "* ]] || fail "Robin may not use Docker"
[ ! -e /home/robin/dobby ] || fail "there are half the files"

say "a folder and a Dobby that aren't this one are left alone"
su robin -c 'mkdir /home/robin/dobby && echo mine >/home/robin/dobby/notes'
refused "$INSTALL --yes"
says "It is left alone"
[ "$(cat /home/robin/dobby/notes)" = mine ]
rm -r /home/robin/dobby
docker run --detach --name other --label com.docker.compose.project=dobby \
  --label com.docker.compose.project.working_dir=/opt/dobby "$IMAGE" >/dev/null
refused "$INSTALL --yes"
says "in /opt/dobby. It is left alone"
[ "$(docker inspect --format '{{.State.Running}}' other)" = true ] || fail "the other one was stopped"
docker rm --force other >/dev/null
# The Python version, from the folder that this one would take.
docker run --detach --name other --label com.docker.compose.project=dobby --label com.docker.compose.service=bot \
  --label com.docker.compose.project.working_dir=/home/robin/dobby "$IMAGE" >/dev/null
refused "$INSTALL --yes"
says "in /home/robin/dobby. It is left alone"
docker rm --force other >/dev/null
mkdir /tmp/timer
printf '#!/bin/sh\ncase "$*" in *is-enabled*dobby-update.timer) ;; *) exit 1 ;; esac\n' >/tmp/timer/systemctl
chmod +x /tmp/timer/systemctl
refused "PATH=/tmp/timer:\$PATH $INSTALL --yes"
says "sudo systemctl disable --now dobby-update.timer"
[ ! -e /home/robin/dobby ] || fail "it went on beside the old timer"

say "with another program on port 8080, up to setup"
perl -MIO::Socket::INET -e 'my $listener = IO::Socket::INET->new(LocalAddr => "127.0.0.1:8080", Listen => 1) or die; sleep' &
sleep 1
export DOBBY_IMAGE="$IMAGE"
echo "export DOBBY_IMAGE=$IMAGE" >>/home/robin/.profile
refused "DOBBY_PORT=9000 $INSTALL --yes"
grep -qx DOBBY_PORT=9000 /home/robin/dobby/.env || fail "the port is forgotten"
rm /home/robin/dobby/.env
refused "$INSTALL --yes"
says 'Stopped at "Setup"'
[ "$(git -C /home/robin/dobby describe --tags)" = "v$VERSION" ] || fail "another version"
grep -qx DOBBY_PORT=8081 /home/robin/dobby/.env || fail "no other port"

say "it runs, and the script changes nothing twice"
robin 'dobby/dobby start'
for _ in $(seq 60); do
  health=$(docker inspect --format '{{.State.Health.Status}}' dobby-dobby-1)
  [ "$health" != healthy ] || break
  sleep 1
done
[ "$health" = healthy ] || fail "Dobby is $health"
state() {
  dpkg-query -W
  cat /etc/apt/sources.list.d/docker.list /etc/group /home/robin/dobby/.env /home/robin/.profile
  sha256sum /etc/apt/keyrings/docker.asc
  git -C /home/robin/dobby rev-parse HEAD
  docker inspect --format '{{.Id}} {{.State.StartedAt}}' dobby-dobby-1
}
state >/tmp/before
robin "$INSTALL --yes" || fail "the second time"
says "already runs"
says "ok       database"
state >/tmp/after
diff /tmp/before /tmp/after || fail "it changed something twice"

say "swap on a Raspberry Pi goes to compressed memory once, and nothing restarts by itself"
mkdir /tmp/pi
printf '#!/bin/sh\ncase "$*" in *rpi-swap*) echo install ok installed ;; *) exec /usr/bin/dpkg-query "$@" ;; esac\n' >/tmp/pi/dpkg-query
chmod +x /tmp/pi/dpkg-query
# The installer's own question: some of GitHub's computers have only compressed memory as swap.
eval "$(sed -n '/^swap_is_on_a_disk() {$/,/^}$/p' /work/install.sh)"
if swap_is_on_a_disk; then
  for _ in 1 2; do
    robin "PATH=/tmp/pi:\$PATH $INSTALL --yes"
    says "restart this machine"
    diff /etc/rpi/swap.conf.d/80-dobby.conf <(printf '[Main]\nMechanism=zram\n') || fail "the swap settings"
    # As a power cut can leave it.
    : >/etc/rpi/swap.conf.d/80-dobby.conf
  done
else
  robin "PATH=/tmp/pi:\$PATH $INSTALL --yes"
  says "never on a disk"
  [ ! -e /etc/rpi ] || fail "it changed the swap settings"
  echo "NOT TESTED: this computer has no swap on a disk"
fi

say "the short commands"
robin dobby/dobby
says "./dobby doctor"
refused 'dobby/dobby nonsense'
robin 'dobby/dobby status'
says healthy
robin 'dobby/dobby logs'
says "Dobby is running"
robin 'dobby/dobby backup'
backup=$(grep -o 'dobby-[0-9-]*\.sqlite3' /tmp/said)
robin 'umask 077; dobby/dobby backup - >copy.sqlite3'
[ "$(head -c 15 /home/robin/copy.sqlite3)" = "SQLite format 3" ] || fail "the copy is no database"
refused 'dobby/dobby restore wrong.sqlite3'
says "$backup"
robin 'dobby/dobby status'
says "Up "
robin "dobby/dobby restore $backup"
says Restored
silent "./dobby start"
robin 'dobby/dobby restore - <copy.sqlite3'
robin 'dobby/dobby status'
says "Up "
# The terminal goes away while it waits for a backup.
restoring() { docker ps --all --quiet --filter name=dobby-restore; }
sleep 100 | su - robin -c 'script -qec "dobby/dobby restore -" /dev/null' >/tmp/said 2>&1 &
for _ in $(seq 60); do [ -z "$(restoring)" ] || break; sleep 1; done
[ -n "$(restoring)" ] || fail "no restore began"
[ -z "$(docker ps --quiet --filter name=dobby-dobby-1)" ] || fail "Dobby runs during a restore"
pkill -KILL -x script
for _ in $(seq 60); do [ -z "$(docker ps --quiet --filter name=dobby-dobby-1)" ] || break; sleep 1; done
[ -n "$(docker ps --quiet --filter name=dobby-dobby-1)" ] || fail "Dobby stays stopped"
[ -z "$(restoring)" ] || fail "the restore still waits"

say "a tunnel starts beside it when it has a token, and goes with it"
token=$(docker volume inspect --format '{{.Mountpoint}}' dobby_tunnel)/token
echo synthetic >"$token"
chown 10001:10001 "$token"
chmod 600 "$token"
printf 'OTHER=kept' >>/home/robin/dobby/.env
# Nobody is there to answer, but it still looks for a token afterwards.
refused 'dobby/dobby setup page'
grep -qx COMPOSE_PROFILES=tunnel /home/robin/dobby/.env || fail "the tunnel is off"
grep -qx OTHER=kept /home/robin/dobby/.env || fail "another setting is gone"
# As after a setup whose terminal went away: the token is there, and the line isn't.
sed -i '/COMPOSE_PROFILES/d' /home/robin/dobby/.env
robin 'dobby/dobby start'
grep -qx COMPOSE_PROFILES=tunnel /home/robin/dobby/.env || fail "start leaves the tunnel off"
[ -n "$(docker ps --all --quiet --filter name=dobby-tunnel-1)" ] || fail "start leaves the tunnel out"
robin 'dobby/dobby restart'
# The real one reads the token as Dobby's user, and says that this isn't one.
for _ in $(seq 30); do
  docker logs dobby-tunnel-1 >/tmp/said 2>&1
  if grep -q "token is not valid" /tmp/said; then break; fi
  sleep 1
done
says "token is not valid"
[ -z "$(docker port dobby-tunnel-1)" ] || fail "the tunnel opens a port"
refused 'dobby/dobby doctor tunnel'
says "The tunnel isn't running"
rm "$token"
refused 'dobby/dobby setup page'
if grep -q COMPOSE_PROFILES /home/robin/dobby/.env; then fail "the tunnel is still on"; fi
grep -qx OTHER=kept /home/robin/dobby/.env || fail "another setting is gone"
[ -z "$(docker ps --all --quiet --filter name=dobby-tunnel-1)" ] || fail "the tunnel is still there"
robin 'dobby/dobby status'
says "Up "

say "only with a speech model does Dobby get more of the machine"
limits() { docker inspect --format '{{.HostConfig.Memory}} {{.HostConfig.NanoCpus}} {{.HostConfig.CpuShares}}' dobby-dobby-1; }
[ "$(limits)" = "536870912 1000000000 0" ] || fail "without a model: $(limits)"
speech=$(docker volume inspect --format '{{.Mountpoint}}' dobby_data)/speech
mkdir -p "$speech/made-up"
for file in encoder.int8.onnx encoder.int8.weights decoder.int8.onnx joiner.int8.onnx tokens.txt silero_vad.onnx; do
  echo synthetic >"$speech/made-up/$file"
done
chown -R 10001:10001 "$speech"
# As if the machine had lost a processor since then. Docker would start nothing with the old number.
echo DOBBY_CPUS=3.0 >>/home/robin/dobby/.env
# shellcheck disable=SC2016 # for the script that this writes
printf '#!/bin/sh\n[ "$1" != info ] || { echo 2; exit; }\nexec /usr/bin/docker "$@"\n' >/usr/local/bin/docker
chmod 755 /usr/local/bin/docker
robin 'dobby/dobby start'
rm /usr/local/bin/docker
[ "$(limits)" = "2684354560 2000000000 256" ] || fail "with two processors: $(limits)"
sed -i '/DOBBY_CPUS/d' /home/robin/dobby/.env
echo DOBBY_CPUS=1.5 >>/home/robin/dobby/.env
robin 'dobby/dobby start'
[ "$(limits)" = "2684354560 1500000000 256" ] || fail "with a model: $(limits)"
# It isn't the model that this Dobby knows. Enter keeps it all the same. Taking it away gives everything back,
# but for the number that Robin chose.
types 'dobby/dobby setup speech' <<<$'\n'
says "Get the new one?"
grep -qx DOBBY_MEMLOCK=-1 /home/robin/dobby/.env || fail "it was kept, but not its memory"
types 'dobby/dobby setup speech' <<<$'n\ny'
says "Removed."
[ ! -e "$speech" ] || fail "the model is still there"
grep '^DOBBY_[MC]' /home/robin/dobby/.env >/tmp/said
[ "$(cat /tmp/said)" = DOBBY_CPUS=1.5 ] || fail "other numbers are left"
sed -i '/DOBBY_CPUS/d' /home/robin/dobby/.env
grep -qx OTHER=kept /home/robin/dobby/.env || fail "another setting is gone"
robin 'dobby/dobby restart'
[ "$(limits)" = "536870912 1000000000 0" ] || fail "after the model: $(limits)"

say "an update that can't be downloaded changes nothing"
sed -i '/DOBBY_IMAGE/d' /home/robin/.profile
unset DOBBY_IMAGE
# This version was downloaded at some time.
published() {
  printf 'FROM %s\nLABEL org.opencontainers.image.revision=%s\n' "$IMAGE" "$2" |
    docker build --quiet --tag "ghcr.io/cseed-org/dobby:$1" - >/dev/null
}
published "$VERSION" "$(git -C /srv/dobby.git rev-parse "v$VERSION^{commit}")"
robin 'dobby/dobby start'
refused 'dobby/dobby update 99.0.0'
says "Dobby is still $VERSION"
[ "$(git -C /home/robin/dobby describe --tags)" = "v$VERSION" ] || fail "the files are from the new version"
refused 'dobby/dobby update 0.0.1'
says "is older"
# A test version stays what it is.
robin 'cd dobby && git -c user.name=Test -c user.email=test@example.org commit --quiet --allow-empty -m test && git tag test-1'
for to in '' 99.0.0; do
  refused "dobby/dobby update $to"
  says "isn't at a release"
done
[ "$(git -C /home/robin/dobby describe --tags)" = test-1 ] || fail "the test version changed"
robin "cd dobby && git checkout --quiet v$VERSION"
git -C /home/robin/dobby remote set-url origin /srv/nowhere.git
refused 'dobby/dobby update'
says "GitHub can't be reached"
git -C /home/robin/dobby remote set-url origin file:///srv/dobby.git
runs() {
  [ "$(docker inspect --format '{{.Config.Image}} {{.State.Running}}' dobby-dobby-1)" = "ghcr.io/cseed-org/dobby:$1 true" ] ||
    fail "$1 doesn't run"
}

say "an image from other files is not started, and the right one is"
# In place of the registry: what it would send is here already. With /tmp/cut, the power goes instead.
mkdir /tmp/registry
# shellcheck disable=SC2016 # for the script that this writes
printf '#!/bin/sh\n[ "$1" != pull ] || { [ ! -e /tmp/cut ] || kill -9 "$PPID"; case "$2" in cloudflare/*) exit 1 ;; esac; exit 0; }\nexec /usr/bin/docker "$@"\n' >/tmp/registry/docker
chmod +x /tmp/registry/docker
# shellcheck disable=SC2016
echo 'export PATH=/tmp/registry:$PATH' >>/home/robin/.profile
published 99.0.0 0000000000000000000000000000000000000000
refused 'dobby/dobby update 99.0.0'
says "was not built from the files"
says "Dobby is still $VERSION"
# The power went between the files and the start. Nothing starts an image that fits no files.
git -C /home/robin/dobby checkout --quiet v99.0.0
for command in start doctor 'update 99.0.0'; do
  refused "dobby/dobby $command"
  says "was not built from the files"
  runs "$VERSION"
done
git -C /home/robin/dobby checkout --quiet "v$VERSION"
published 99.0.0 "$(git -C /srv/dobby.git rev-parse 'v99.0.0^{commit}')"
# Its tunnel can't be downloaded, so nothing of it starts.
echo COMPOSE_PROFILES=tunnel >>/home/robin/dobby/.env
refused 'dobby/dobby update 99.0.0'
says "The tunnel's image can't be downloaded"
says "Dobby is still $VERSION"
[ "$(git -C /home/robin/dobby describe --tags)" = "v$VERSION" ] || fail "the files changed without the tunnel"
sed -i '/COMPOSE_PROFILES/d' /home/robin/dobby/.env
types 'dobby/dobby update' <<<n
[ "$(git -C /home/robin/dobby describe --tags)" = "v$VERSION" ] || fail "it updated without a yes"
touch /tmp/cut
refused 'dobby/dobby update 99.0.0'
rm /tmp/cut
runs "$VERSION"
# `doctor` finds what was never set up here.
types 'dobby/dobby update' <<<y && fail "doctor found nothing"
says "Saved /data/backups/"
says "it was $VERSION, and its backup is dobby-"
says "#go-back-a-version"
[ "$(git -C /home/robin/dobby describe --tags)" = v99.0.0 ] || fail "the files are from the old version"
runs 99.0.0
refused 'dobby/dobby update'
says "99.0.0 already"
if /home/robin/dobby/dobby start >/tmp/said 2>&1; then fail "root may use Robin's files"; fi
says "Use the login that installed Dobby"
# Broken off after the files changed: the old one still runs.
git -C /home/robin/dobby checkout --quiet "v$VERSION"
robin 'dobby/dobby start'
runs "$VERSION"
git -C /home/robin/dobby checkout --quiet v99.0.0
refused 'dobby/dobby update'
runs 99.0.0
says "it was $VERSION."
says "#go-back-a-version"

say "uninstall asks, and leaves nothing of Dobby and all of the rest"
# A tunnel of someone's own, on Dobby's network.
docker run --detach --name neighbour --volume neighbour:/data --network dobby_default "$IMAGE" >/dev/null
types 'dobby/dobby uninstall' <<<n
says "Nothing was deleted"
says "umask 077"
docker volume inspect dobby_data >/dev/null
types 'dobby/dobby uninstall' <<<y
if docker volume inspect dobby_data >/dev/null 2>&1; then fail "the data is still there"; fi
if docker volume inspect dobby_tunnel >/dev/null 2>&1; then fail "the tunnel's token is still there"; fi
[ -z "$(docker ps --all --quiet --filter label=com.docker.compose.project=dobby)" ] || fail "a container is left"
says "docker network rm dobby_default"
says "Deleted."
[ "$(docker inspect --format '{{.State.Running}}' neighbour)" = true ] || fail "the neighbour was stopped"

say "all of it works"
