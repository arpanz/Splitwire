#!/bin/sh
# Installs Cloudflare WARP (the cloudflare-warp package) from Cloudflare's own package
# repository, as https://pkg.cloudflareclient.com/ describes. Runs as root: Splitwire's panel
# runs it through pkexec (which asks for your password), install.sh through sudo.
#
# It never registers WARP or accepts Cloudflare's terms: you do that yourself afterwards with
# `warp-cli registration new`.
#
# Exit codes (Splitwire's panel reads them):
#   0  installed (or already was)
#   10 this Linux has neither apt nor dnf/yum
#   11 Cloudflare has no packages for this release (codename printed)
#   12 Cloudflare's servers couldn't be reached (the network may block them)
#   13 another installation holds the package manager's lock
#   other: the package manager's own failure
set -u
# Files this writes (the keyring, the repository list) must be readable by apt's own user.
umask 022
# The package managers' messages are read below (is_lock, is_network), in English; pkexec and
# sudo pass the desktop's language through.
LC_ALL=C
export LC_ALL
unset LANGUAGE

say() { printf '%s\n' "$*"; }
KEY_URL=https://pkg.cloudflareclient.com/pubkey.gpg
REPO=https://pkg.cloudflareclient.com

if [ "$(id -u)" != 0 ]; then
  say "Run this as root (sudo sh $0)." >&2
  exit 1
fi

enable_service() {
  if command -v systemctl >/dev/null 2>&1; then
    systemctl enable --now warp-svc >/dev/null 2>&1 || true
  fi
}

if command -v warp-cli >/dev/null 2>&1; then
  enable_service
  say "Cloudflare WARP is already installed."
  exit 0
fi

tmp=$(mktemp -d) || exit 1
trap 'rm -rf "$tmp"' EXIT
trap 'exit 130' INT TERM

# The package manager's lock (another installation running), not "blocked" and the like.
is_lock() { grep -qi 'could not get lock\|unable to acquire\|is locked\|waiting for process\|lock.*held by' "$1"; }
# Couldn't reach a server.
is_network() { grep -qi 'could not resolve\|failed to fetch\|could not connect\|connection failed\|timed out\|temporary failure\|unable to connect\|cannot download\|failed to download\|curl error\|network is unreachable\|ssl handshake\|tls handshake\|gnutls\|certificate verif\|ssl_connect\|ssl connect' "$1"; }

fetch() { # url dest
  curl -fsSL --connect-timeout 20 --speed-limit 1024 --speed-time 60 -o "$2" "$1"
}

# apt-get install with a retry after refreshing every package list, for a computer whose lists
# are old (packages WARP needs from the distribution moved on since). Errors in $tmp/err.
apt_install() {
  DEBIAN_FRONTEND=noninteractive apt-get -o DPkg::Lock::Timeout=60 install -y "$@" 2>"$tmp/err" && return 0
  is_lock "$tmp/err" && return 1
  grep -qi '404\|unable to fetch\|unable to locate\|has no installation candidate' "$tmp/err" || return 1
  say "Refreshing the package lists and trying again…"
  apt-get -o DPkg::Lock::Timeout=60 update >/dev/null 2>&1 || true
  DEBIAN_FRONTEND=noninteractive apt-get -o DPkg::Lock::Timeout=60 install -y "$@" 2>"$tmp/err"
}

# curl fetches everything below. Ubuntu doesn't always have it.
if ! command -v curl >/dev/null 2>&1; then
  say "Installing curl first…"
  : >"$tmp/err"
  if command -v apt-get >/dev/null 2>&1; then
    apt_install curl ca-certificates
  elif command -v dnf >/dev/null 2>&1; then
    dnf install -y curl 2>"$tmp/err"
  elif command -v yum >/dev/null 2>&1; then
    yum install -y curl 2>"$tmp/err"
  fi
  if ! command -v curl >/dev/null 2>&1; then
    cat "$tmp/err" >&2
    if is_lock "$tmp/err"; then exit 13; fi
    if is_network "$tmp/err"; then exit 12; fi
    say "This needs curl. Install it (for example: sudo apt install curl), then try again." >&2
    exit 1
  fi
fi

if command -v apt-get >/dev/null 2>&1; then
  # Derivatives (Mint, Pop!_OS, elementary) name the Ubuntu release they're built on.
  . /etc/os-release 2>/dev/null || true
  # LMDE names its Debian release in DEBIAN_CODENAME.
  codename=${UBUNTU_CODENAME:-${DEBIAN_CODENAME:-${VERSION_CODENAME:-}}}
  if [ -z "$codename" ] && command -v lsb_release >/dev/null 2>&1; then codename=$(lsb_release -cs); fi
  if [ -z "$codename" ]; then
    say "Couldn't tell which release of Linux this is." >&2
    exit 11
  fi
  if ! curl -fsS --connect-timeout 20 -o /dev/null "$REPO/dists/$codename/Release" 2>"$tmp/err"; then
    if grep -q ' 404' "$tmp/err"; then
      say "Cloudflare has no WARP packages for \"$codename\"." >&2
      exit 11
    fi
    cat "$tmp/err" >&2
    say "Couldn't reach Cloudflare's package server. This network may block it." >&2
    exit 12
  fi
  fetch "$KEY_URL" "$tmp/key" || { say "Couldn't download Cloudflare's signing key." >&2; exit 12; }
  # Only what Cloudflare's key looks like goes into the keyring (not a network's block page).
  grep -q 'BEGIN PGP PUBLIC KEY BLOCK' "$tmp/key" || { say "The network sent something other than Cloudflare's key." >&2; exit 12; }
  if command -v gpg >/dev/null 2>&1; then
    keyring=/usr/share/keyrings/cloudflare-warp-archive-keyring.gpg
    gpg --batch --yes --dearmor --output "$keyring" "$tmp/key" || exit 1
    chmod 0644 "$keyring"
  else
    # apt 2.4 and newer read an armored key with an .asc name.
    keyring=/usr/share/keyrings/cloudflare-warp-archive-keyring.asc
    install -m 0644 "$tmp/key" "$keyring" || exit 1
  fi
  list=/etc/apt/sources.list.d/cloudflare-client.list
  echo "deb [signed-by=$keyring] $REPO/ $codename main" > "$list" || exit 1
  chmod 0644 "$list"
  undo() { rm -f "$list" "$keyring"; }
  # Waits up to a minute for another installation to finish. Error-Mode=any: a repository
  # that couldn't be fetched is an error, not a warning.
  apt-get -o DPkg::Lock::Timeout=60 update -o Dir::Etc::sourcelist="$list" -o Dir::Etc::sourceparts=- \
    -o APT::Get::List-Cleanup=0 -o APT::Update::Error-Mode=any 2>"$tmp/err"
  rc=$?
  if [ $rc -ne 0 ]; then
    cat "$tmp/err" >&2
    undo
    if is_lock "$tmp/err"; then exit 13; fi
    if is_network "$tmp/err"; then exit 12; fi
    exit $rc
  fi
  apt_install cloudflare-warp
  rc=$?
  if [ $rc -ne 0 ]; then
    cat "$tmp/err" >&2
    if is_lock "$tmp/err"; then exit 13; fi
    if is_network "$tmp/err"; then exit 12; fi
    # The repo stays: the next try (or `apt-get install cloudflare-warp`) uses it.
    exit $rc
  fi
  enable_service
  say "Cloudflare WARP is installed."
  exit 0
fi

pm=
if command -v dnf >/dev/null 2>&1; then pm=dnf; elif command -v yum >/dev/null 2>&1; then pm=yum; fi
if [ -n "$pm" ]; then
  fetch "$REPO/cloudflare-warp-ascii.repo" "$tmp/repo" || { say "Couldn't reach Cloudflare's package server. This network may block it." >&2; exit 12; }
  grep -q 'pkg.cloudflareclient.com' "$tmp/repo" || { say "The network sent something other than Cloudflare's repository file." >&2; exit 12; }
  fetch "$KEY_URL" "$tmp/key" || { say "Couldn't download Cloudflare's signing key." >&2; exit 12; }
  grep -q 'BEGIN PGP PUBLIC KEY BLOCK' "$tmp/key" || { say "The network sent something other than Cloudflare's key." >&2; exit 12; }
  # The repository file's baseurl ends in $releasever (rpm/43, rpm/9...): Cloudflare builds only
  # some Fedora and RHEL releases. Without this check, a release it skips would get a
  # repository that breaks dnf.
  fedora=$(rpm -E '%{?fedora}' 2>/dev/null)
  rel=$(rpm -E '%{?fedora}%{?rhel}' 2>/dev/null)
  case $rel in
    ''|*[!0-9]*) say "Couldn't tell which release of Linux this is." >&2; exit 11 ;;
  esac
  # 0: Cloudflare has packages for release $1; 1: it hasn't (404); 2: its server couldn't be reached.
  has_release() {
    base=$(sed -n 's/^baseurl=//p' "$tmp/repo" | head -n 1 | sed "s/\$releasever/$1/")
    case $base in https://*) ;; *) base=$REPO/rpm/$1 ;; esac
    curl -fsS --connect-timeout 20 --max-time 60 -o /dev/null "${base%/}/repodata/repomd.xml" 2>"$tmp/err" && return 0
    grep -q ' 404' "$tmp/err" && return 1
    return 2
  }
  use=$rel
  has_release "$rel"; st=$?
  # A new Fedora often comes out before Cloudflare builds for it, and its packages for the one
  # or two releases before install there. (Not on RHEL: a new major release is a bigger step.)
  if [ $st = 1 ] && [ -n "$fedora" ]; then
    for older in $((rel - 1)) $((rel - 2)); do
      has_release "$older"; st=$?
      if [ $st != 1 ]; then use=$older; break; fi
    done
  fi
  if [ $st = 1 ]; then
    say "Cloudflare has no WARP packages for release $rel of this Linux." >&2
    exit 11
  fi
  if [ $st != 0 ]; then
    cat "$tmp/err" >&2
    say "Couldn't reach Cloudflare's package server. This network may block it." >&2
    exit 12
  fi
  if [ "$use" != "$rel" ]; then
    say "Cloudflare has no WARP packages for Fedora $rel yet; using the ones for Fedora $use."
    # The repository stays on that release. skip_if_unavailable: once Cloudflare drops it, dnf
    # warns about this repository instead of refusing to work.
    sed "s/\$releasever/$use/g" "$tmp/repo" > "$tmp/repo.pinned" || exit 1
    if [ -n "$(tail -c 1 "$tmp/repo.pinned")" ]; then echo >> "$tmp/repo.pinned"; fi
    echo 'skip_if_unavailable=1' >> "$tmp/repo.pinned"
    mv "$tmp/repo.pinned" "$tmp/repo" || exit 1
  fi
  # Cloudflare replaced its key on 2025-09-12; an older copy must go first.
  rpm -e 'gpg-pubkey(4fa1c3ba-61abda35)' >/dev/null 2>&1 || true
  rpm --import "$tmp/key" || exit 1
  install -m 0644 "$tmp/repo" /etc/yum.repos.d/cloudflare-warp.repo || exit 1
  $pm install -y cloudflare-warp 2>"$tmp/err"
  rc=$?
  if [ $rc -ne 0 ]; then
    cat "$tmp/err" >&2
    if is_lock "$tmp/err"; then exit 13; fi
    if is_network "$tmp/err"; then exit 12; fi
    exit $rc
  fi
  enable_service
  say "Cloudflare WARP is installed."
  exit 0
fi

say "Cloudflare packages WARP for Ubuntu, Debian, Fedora and RHEL. This Linux has neither apt nor dnf." >&2
exit 10
