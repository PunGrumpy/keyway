#!/bin/sh
# Install, upgrade or remove keyway.
#
#   curl -fsSL https://raw.githubusercontent.com/PunGrumpy/keyway/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/PunGrumpy/keyway/main/install.sh | sh -s -- --dry-run
#
# It downloads the release archive for this machine, checks it against the `.sha256` beside it,
# and puts `keyway` and `kw` in $KEYWAY_BIN (default ~/.local/bin). Running it again upgrades.
# Everything is inside main, so a download cut short runs nothing.

set -eu

REPO="PunGrumpy/keyway"
DOCS="https://github.com/${REPO}#quickstart"

usage() {
  cat <<'EOF'
Install, upgrade or remove keyway.

Usage: install.sh [--version X.Y.Z] [--dry-run] [--uninstall]

Options:
  --version X.Y.Z  Install this release instead of the latest
  --dry-run        Print every step and change nothing
  --uninstall      Remove keyway and kw from KEYWAY_BIN; the history stays
  -h, --help       Print this help

Environment:
  KEYWAY_BIN       Where keyway and kw go (default ~/.local/bin)
  KEYWAY_BASE_URL  Where releases are downloaded from
                   (default https://github.com/PunGrumpy/keyway/releases/download)

Run it again to upgrade. With curl: curl -fsSL <url> | sh -s -- --version 0.1.0
EOF
}

# Colour only on a terminal, and never under NO_COLOR, unless CLICOLOR_FORCE says otherwise.
paint() {
  if [ -n "${CLICOLOR_FORCE:-}" ] && [ "${CLICOLOR_FORCE}" != 0 ]; then
    return 0
  fi
  [ -z "${NO_COLOR:-}" ] && [ -t "$1" ] && [ "${TERM:-}" != dumb ]
}

step() {
  if paint 1; then
    printf '\033[2m› %s\033[22m\n' "$*"
  else
    printf '› %s\n' "$*"
  fi
}

label() {
  if paint 2; then
    printf '\033[1m%s\033[22m' "$1"
  else
    printf '%s' "$1"
  fi
}

warn() {
  printf '! %s\n' "$*" >&2
}

# fail MESSAGE [FIX]: print the error, then a next step when there is one, and exit 1.
fail() {
  {
    printf '%s %s\n' "$(label Error:)" "$1"
    if [ -n "${2:-}" ]; then
      printf '%s %s\n' "$(label Fix:)" "$2"
    fi
    printf '%s %s\n' "$(label 'Learn More:')" "$DOCS"
  } >&2
  exit 1
}

usage_error() {
  {
    printf '%s %s\n' "$(label Error:)" "$1"
    printf '%s %s\n' "$(label Fix:)" "run install.sh --help for the options."
  } >&2
  exit 2
}

has() {
  command -v "$1" >/dev/null 2>&1
}

# fetch URL FILE: download with curl, or wget when there is no curl.
fetch() {
  if has curl; then
    curl -fsSL -o "$2" "$1"
  elif has wget; then
    wget -q -O "$2" "$1"
  else
    fail "neither curl nor wget is installed" "install curl, then run this again."
  fi
}

# Prints the latest release's version, without the leading v.
latest() {
  api="https://api.github.com/repos/${REPO}/releases/latest"
  if has curl; then
    json=$(curl -fsSL "$api" 2>/dev/null) || json=""
  elif has wget; then
    json=$(wget -q -O - "$api" 2>/dev/null) || json=""
  else
    fail "neither curl nor wget is installed" "install curl, then run this again."
  fi
  tag=$(printf '%s\n' "$json" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"v\{0,1\}\([^"]*\)".*/\1/p' | head -n 1)
  if [ -z "$tag" ]; then
    fail "cannot find the latest keyway release at ${api}" \
      "check your connection, or name a release with --version X.Y.Z."
  fi
  printf '%s\n' "$tag"
}

# The release target for this machine, as the release workflow names its archives.
target() {
  os=$(uname -s)
  arch=$(uname -m)
  case "${os}/${arch}" in
    Darwin/arm64 | Darwin/aarch64) echo aarch64-apple-darwin ;;
    Darwin/x86_64) echo x86_64-apple-darwin ;;
    Linux/aarch64 | Linux/arm64) echo aarch64-unknown-linux-musl ;;
    Linux/x86_64 | Linux/amd64) echo x86_64-unknown-linux-musl ;;
    *)
      fail "no keyway release for ${os} ${arch}" \
        "on Linux and macOS, build it yourself: https://github.com/${REPO}/blob/main/CONTRIBUTING.md#building-keyway"
      ;;
  esac
}

sha256() {
  if has shasum; then
    shasum -a 256 "$1" | cut -d ' ' -f 1
  elif has sha256sum; then
    sha256sum "$1" | cut -d ' ' -f 1
  else
    fail "neither shasum nor sha256sum is installed" "install one, then run this again."
  fi
}

on_path() {
  case ":${PATH}:" in
    *":$1:"*) return 0 ;;
    *) return 1 ;;
  esac
}

tmp=""
cleanup() {
  if [ -n "$tmp" ]; then
    rm -rf "$tmp"
  fi
  for name in keyway kw; do
    rm -f "${bin_dir:-}/.${name}.new" 2>/dev/null || true
  done
}

install_keyway() {
  if [ -z "$version" ]; then
    step "Find the latest release"
    version=$(latest)
  fi
  triple=$(target)
  name="keyway-${version}-${triple}"
  release="${base_url%/}/v${version}"
  step "Install keyway ${version} for ${triple} into ${bin_dir}"

  if [ "$dry_run" = 0 ]; then
    tmp=$(mktemp -d "${TMPDIR:-/tmp}/keyway-install.XXXXXX")
  fi
  for file in "${name}.tar.gz" "${name}.tar.gz.sha256"; do
    step "Download ${release}/${file}"
    if [ "$dry_run" = 0 ]; then
      fetch "${release}/${file}" "${tmp}/${file}" ||
        fail "cannot download ${release}/${file}" \
          "check that keyway ${version} exists and that you are online."
    fi
  done

  step "Check ${name}.tar.gz against its SHA-256"
  if [ "$dry_run" = 0 ]; then
    want=$(cut -d ' ' -f 1 <"${tmp}/${name}.tar.gz.sha256")
    got=$(sha256 "${tmp}/${name}.tar.gz")
    if [ -z "$want" ] || [ "$want" != "$got" ]; then
      fail "${name}.tar.gz does not match its SHA-256 (expected ${want:-nothing}, got ${got}); nothing was installed" \
        "run this again; if it fails again, report it at https://github.com/${REPO}/issues."
    fi
  fi

  step "Unpack ${name}.tar.gz"
  if [ "$dry_run" = 0 ]; then
    tar -xzf "${tmp}/${name}.tar.gz" -C "$tmp" ||
      fail "cannot unpack ${name}.tar.gz; nothing was installed" "run this again."
    for exe in keyway kw; do
      if [ ! -f "${tmp}/${name}/${exe}" ]; then
        fail "${name}.tar.gz has no ${exe}; nothing was installed" \
          "report it at https://github.com/${REPO}/issues."
      fi
    done
    mkdir -p "$bin_dir" ||
      fail "cannot create ${bin_dir}" "set KEYWAY_BIN to a directory you can write."
  fi

  # Copy next to the target, then rename: a keyway that is running keeps its old file, and a
  # copy cut short never replaces a working one.
  for exe in keyway kw; do
    step "Move ${exe} to ${bin_dir}/${exe}"
    if [ "$dry_run" = 0 ]; then
      cp "${tmp}/${name}/${exe}" "${bin_dir}/.${exe}.new" ||
        fail "cannot write to ${bin_dir}" "set KEYWAY_BIN to a directory you can write."
      chmod 755 "${bin_dir}/.${exe}.new"
      mv -f "${bin_dir}/.${exe}.new" "${bin_dir}/${exe}"
    fi
  done

  if [ "$dry_run" = 1 ]; then
    echo "Dry run: nothing was downloaded or changed."
    return 0
  fi
  if ! on_path "$bin_dir"; then
    warn "${bin_dir} is not on your PATH. Add it in your shell's profile:"
    warn "  export PATH=\"${bin_dir}:\$PATH\""
  fi
  echo "Run keyway to pick a host."
}

uninstall_keyway() {
  state="${XDG_STATE_HOME:-${HOME}/.local/state}/keyway"
  found=0
  for exe in keyway kw; do
    path="${bin_dir}/${exe}"
    if [ -f "$path" ] && [ ! -L "$path" ]; then
      found=1
      step "Remove ${path}"
      if [ "$dry_run" = 0 ]; then
        rm -f "$path"
      fi
    elif [ -e "$path" ] || [ -L "$path" ]; then
      found=1
      warn "${path} is not a regular file, so it stays; remove it yourself if it is keyway's."
    fi
  done
  if [ "$found" = 0 ]; then
    fail "keyway is not installed in ${bin_dir}" \
      "set KEYWAY_BIN to the directory you installed it in."
  fi
  if [ "$dry_run" = 1 ]; then
    echo "Dry run: nothing was removed."
  fi
  echo "Your history in ${state} stays; remove it yourself if you want it gone."
}

main() {
  version=""
  dry_run=0
  uninstall=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --version)
        [ $# -ge 2 ] || usage_error "--version needs a version, such as --version 0.1.0"
        version=$2
        shift 2
        continue
        ;;
      --version=*) version=${1#--version=} ;;
      --dry-run) dry_run=1 ;;
      --uninstall) uninstall=1 ;;
      -h | --help)
        usage
        exit 0
        ;;
      *) usage_error "unknown option \"$1\"" ;;
    esac
    shift
  done

  version=${version#v}
  case "$version" in
    *[!0-9.]* | .* | *. | *..*) usage_error "\"${version}\" is not a version such as 0.1.0" ;;
    *) ;;
  esac

  bin_dir=${KEYWAY_BIN:-${HOME}/.local/bin}
  base_url=${KEYWAY_BASE_URL:-https://github.com/${REPO}/releases/download}

  trap cleanup EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM

  if [ "$uninstall" = 1 ]; then
    uninstall_keyway
  else
    install_keyway
  fi
}

main "$@"
