#!/bin/sh
# Installs luce, or brings it up to date.
#
#     curl -fsSL https://raw.githubusercontent.com/adityachauhan0/luce-cli/main/install.sh | sh
#
# It puts one file in ~/.local/bin (or $LUCE_BIN), and checks it arrived whole. LUCE_VERSION=v0.1.0
# picks a version. To remove luce, delete that file. Your library is in ~/.luce, and isn't touched.
set -eu

repo=adityachauhan0/luce-cli
bin=${LUCE_BIN:-$HOME/.local/bin}
version=${LUCE_VERSION:-latest}
source_way="With Rust installed, build it instead: cargo install --locked --git https://github.com/$repo luce-cli"

say() { printf '%s\n' "$*"; }
stop() { printf '%s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || stop "This needs $1, which isn't here."; }

main() {
  need curl; need tar; need uname
  case "$(uname -s) $(uname -m)" in
    "Darwin arm64") target=aarch64-apple-darwin ;;
    "Darwin x86_64")
      [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ] || stop "There is no luce for Intel Macs yet."
      target=aarch64-apple-darwin ;;
    "Linux x86_64") target=x86_64-unknown-linux-gnu ;;
    "Linux aarch64" | "Linux arm64") target=aarch64-unknown-linux-gnu ;;
    *) stop "There is no ready-made luce for $(uname -s) on $(uname -m). $source_way" ;;
  esac

  case $version in
    latest) from=https://github.com/$repo/releases/latest/download ;;
    *) from=https://github.com/$repo/releases/download/$version ;;
  esac
  from=${LUCE_FROM:-$from}
  file=luce-$target.tar.gz

  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  say "Fetching luce for $target"
  curl -fL --retry 3 --progress-bar -o "$work/$file" "$from/$file" || stop "The download failed. Try again in a moment."
  curl -fsSL --retry 3 -o "$work/SHA256SUMS" "$from/SHA256SUMS" || stop "The download failed. Try again in a moment."

  want=$(awk -v f="$file" '$2 == f || $2 == "*" f { print $1 }' "$work/SHA256SUMS")
  if command -v sha256sum >/dev/null 2>&1; then have=$(sha256sum "$work/$file" | cut -d' ' -f1)
  else have=$(shasum -a 256 "$work/$file" | cut -d' ' -f1); fi
  [ -n "$want" ] && [ "$want" = "$have" ] || stop "The download is damaged, so nothing was installed. Try again."

  tar -xzf "$work/$file" -C "$work"
  "$work/luce" --version >/dev/null 2>&1 || stop "luce doesn't run on this system: it may be older than luce needs (glibc 2.39). $source_way"
  mkdir -p "$bin"
  # In one move, so a luce that is open goes on as it was.
  cp "$work/luce" "$bin/.luce.new" && chmod 755 "$bin/.luce.new" && mv -f "$bin/.luce.new" "$bin/luce"

  say "Installed $("$bin/luce" --version) in $bin"
  if [ "$(uname -s)" = Linux ] && ! command -v pdftotext >/dev/null 2>&1; then
    say "To read PDFs, install Poppler too: the package is poppler-utils, or poppler on Arch."
  fi
  case ":$PATH:" in
    *":$bin:"*) say "Type luce to begin." ;;
    *) say "Add it to your path, then type luce to begin:"; say "  export PATH=\"$bin:\$PATH\"" ;;
  esac
}
main
