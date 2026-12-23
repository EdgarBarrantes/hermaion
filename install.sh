#!/bin/sh
# Installs Hermaion for the current user. No root, and nothing outside the folders named below.
#   ./install.sh               build (or use the program next to this file) and install
#   ./install.sh --uninstall   remove it; your projects and the certificate stay
#   ./install.sh --package     make an archive for a computer without Rust and pnpm
set -eu

NAME=hermaion
TITLE=Hermaion
HERE=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
PREFIX=${PREFIX:-${HOME:?}/.local}
LIB=${PREFIX:?}/lib/${NAME:?}-toolkit
BIN=${PREFIX:?}/bin/${NAME:?}
APPS=${XDG_DATA_HOME:-$PREFIX/share}/applications

say() { printf '%s\n' "$*"; }
die() { printf 'install: %s\n' "$*" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }

# The command is a link into our own folder, so that another program of the same name is
# recognised, and neither replaced nor removed.
ours() { [ "$(readlink "$BIN" 2>/dev/null)" = "$LIB/$NAME" ]; }

# node_ok VERSION: is Node there, and at least that new?
node_ok() {
  has node || return 1
  v=$(node --version 2>/dev/null) || return 1
  v=${v#v}; v=${v%%.*}
  case $v in ''|*[!0-9]*) return 1 ;; esac
  [ "$v" -ge "$1" ]
}

# Named files only, and never a whole folder: rmdir refuses one that is not empty.
uninstall() {
  if ours; then rm -f "${BIN:?}"; fi
  rm -f "${LIB:?}/${NAME:?}" "${LIB:?}/icon.svg" "${LIB:?}/start"
  rm -f "${APPS:?}/${NAME:?}-toolkit.desktop" "${APPS:?}/${NAME:?}-learn.desktop"
  rmdir "${LIB:?}" 2>/dev/null || true
  say "$TITLE is removed. Your projects and the certificate are still in ~/.local/share/$NAME;"
  say "delete that folder yourself if you do not want them."
}

build() {
  missing=
  has cargo || missing="$missing
  Rust          https://rustup.rs"
  node_ok 24 || missing="$missing
  Node.js 24+   https://nodejs.org"
  has cc || missing="$missing
  a C compiler  on Ubuntu or Debian: sudo apt install build-essential"
  if has pnpm; then PNPM=pnpm
  elif has corepack; then PNPM='corepack pnpm'
  else missing="$missing
  pnpm 10+      https://pnpm.io/installation"
  fi
  [ -z "$missing" ] || die "to build $TITLE, install these first, then run this again:$missing"
  say "Building the interface..."
  (cd "$HERE/ui" && $PNPM install --frozen-lockfile && $PNPM build) || die "the interface did not build"
  say "Building the program. The first time takes a few minutes..."
  (cd "$HERE" && cargo build --release --locked) || die "the program did not build"
  BUILT=${CARGO_TARGET_DIR:-$HERE/target}/release/$NAME
}

# desktop FILE TITLE COMMENT ARGUMENTS
desktop() {
  cat > "$APPS/$1" <<EOF
[Desktop Entry]
Type=Application
Name=$2
Comment=$3
Exec="$LIB/start" $4
Icon=$LIB/icon.svg
Terminal=true
Categories=Development;Security;
EOF
}

install_it() {
  if { [ -e "$BIN" ] || [ -L "$BIN" ]; } && ! ours; then
    die "$BIN exists and belongs to another program. Move it away, or choose another place: PREFIX=/some/folder ./install.sh"
  fi
  mkdir -p "$LIB" "$PREFIX/bin" "$APPS"
  # Written beside and moved over, so a copy that is running is not disturbed.
  cp "$1" "$LIB/.new" && chmod 755 "$LIB/.new" && mv -f "$LIB/.new" "$LIB/$NAME"
  cat > "$LIB/icon.svg" <<'EOF'
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="#1b1e2b"/><g fill="none" stroke-width="5" stroke-linecap="round" stroke-linejoin="round"><path d="M14 25h34M39 15l10 10-10 10" stroke="#f5a94c"/><path d="M50 41H16M25 31L15 41l10 10" stroke="#5cc8c2"/></g></svg>
EOF
  # The menu does not know the PATH that a shell sets up, where Node often is (nvm, mise, fnm).
  cat > "$LIB/start" <<'EOF'
#!/bin/sh
# Started from the applications menu: runs the program from the user's own shell, and keeps the
# window open when something went wrong.
program=$(dirname -- "$(readlink -f -- "$0")")/PROGRAM
case ${SHELL:-} in
  */bash|*/zsh) "$SHELL" -ic '"$0" "$@"' "$program" "$@" ;;
  *) "$program" "$@" ;;
esac || { printf '\nPress Enter to close this window. '; read -r _; }
EOF
  sed -i "s/PROGRAM/$NAME/" "$LIB/start"
  chmod 755 "$LIB/start"
  ln -sfn "$LIB/$NAME" "$BIN"
  desktop "$NAME-toolkit.desktop" "$TITLE" "Web security testing toolkit" "--open"
  desktop "$NAME-learn.desktop" "Learn web security ($TITLE)" "The OWASP Top 10 course and its practice lab" "learn"

  say ""
  say "Installed. Start it from the applications menu, or type:"
  case ":$PATH:" in
    *":$PREFIX/bin:"*) run=$NAME ;;
    *) run=$BIN ;;
  esac
  say "  $run learn     the OWASP Top 10 course, with its practice lab"
  say "  $run --open    $TITLE alone"
  [ "$run" = "$NAME" ] || say "$PREFIX/bin is not in your PATH: add it to type just '$NAME'."
  node_ok 24 || say "Note: the course needs Node.js 24 or newer: https://nodejs.org"
  has google-chrome || has google-chrome-stable || has chromium || has chromium-browser ||
    say "Note: Chrome or Chromium was not found. Without it, open the addresses and set the proxy by hand."
}

package() {
  build
  out=$NAME-linux-$(uname -m)
  tar -czf "$HERE/$out.tar.gz" --transform "s,^,$out/," \
    -C "$(dirname "$BUILT")" "$NAME" -C "$HERE" install.sh LICENSE
  say "Made $HERE/$out.tar.gz. On the other computer: unpack it and run ./install.sh"
}

[ "$(uname -s)" = Linux ] || die "$TITLE runs on Linux only, for now"
[ "$(id -u)" != 0 ] || die "run this as yourself, not as root: it installs into your home folder"
case ${1:-} in
  '') if [ -f "$HERE/$NAME" ]; then BUILT=$HERE/$NAME; else build; fi
      "$BUILT" --version >/dev/null 2>&1 || die "$BUILT does not run on this computer: build from source instead"
      install_it "$BUILT" ;;
  --uninstall) uninstall ;;
  --package) package ;;
  *) sed -n '2,5s/^# \{0,1\}//p' "$0"; [ "$1" = --help ] || exit 2 ;;
esac
