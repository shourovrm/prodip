#!/bin/sh
# Installs Prodip on Linux or macOS:
#   curl -fsSL https://github.com/shourovrm/prodip/releases/latest/download/install.sh | sh
# It downloads this system's binary from the latest GitHub release, checks
# its minisign signature when minisign is installed, and puts it in
# ~/.local/bin (or $PRODIP_INSTALL_DIR).
set -eu

releases="https://github.com/shourovrm/prodip/releases/latest/download"
public_key="RELEASE_PUBLIC_KEY"
install_dir="${PRODIP_INSTALL_DIR:-$HOME/.local/bin}"

case "$(uname -s)/$(uname -m)" in
  Linux/x86_64) asset="prodip-x86_64-linux" ;;
  Linux/aarch64 | Linux/arm64) asset="prodip-aarch64-linux" ;;
  Darwin/*) asset="prodip-universal-macos" ;;
  *) echo "prodip: no release for $(uname -s) $(uname -m)" >&2; exit 1 ;;
esac

download() {
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL -o "$2" "$1"
  else
    wget -q -O "$2" "$1"
  fi
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
echo "Downloading $asset ..."
download "$releases/$asset" "$work/prodip"
download "$releases/$asset.minisig" "$work/prodip.minisig"

if command -v minisign >/dev/null 2>&1; then
  minisign -Vm "$work/prodip" -x "$work/prodip.minisig" -P "$public_key" >/dev/null
  echo "Signature checked."
else
  echo "minisign is not installed, so the signature was not checked; the" >&2
  echo "download came over HTTPS from GitHub. 'prodip update' always checks it." >&2
fi

mkdir -p "$install_dir"
chmod 755 "$work/prodip"
mv "$work/prodip" "$install_dir/prodip"
echo "Installed $install_dir/prodip"
case ":$PATH:" in
  *":$install_dir:"*) ;;
  *) echo "Add $install_dir to your PATH to run 'prodip'." ;;
esac
