#!/usr/bin/env bash
set -euo pipefail

# Rootless installer for ramtier (binary + optional Omarchy bar widget & systemd --user unit).
# Never modifies /etc or system swap configs automatically.

PREFIX_BIN="${HOME}/.local/bin"
OMARCHY_PLUGINS="${HOME}/.config/omarchy/plugins"
SYSTEMD_USER_DIR="${HOME}/.config/systemd/user"

echo "Building ramtier (--release)..."
cargo build --release

mkdir -p "$PREFIX_BIN"
install -m 755 target/release/ramtier "${PREFIX_BIN}/ramtier"
echo "Installed binary -> ${PREFIX_BIN}/ramtier"

mkdir -p "$SYSTEMD_USER_DIR"
install -m 644 contrib/omarchy/ramtier-user.service "${SYSTEMD_USER_DIR}/ramtier.service"
echo "Installed user unit -> ${SYSTEMD_USER_DIR}/ramtier.service (disabled by default; enable with: systemctl --user enable --now ramtier.service)"

if [[ -d "${HOME}/.config/omarchy" ]]; then
  mkdir -p "$OMARCHY_PLUGINS"
  rm -rf "${OMARCHY_PLUGINS}/isaque.ramtier"
  cp -r contrib/omarchy-plugin/isaque.ramtier "${OMARCHY_PLUGINS}/isaque.ramtier"
  echo "Installed Omarchy bar plugin -> ${OMARCHY_PLUGINS}/isaque.ramtier"
  if command -v omarchy >/dev/null 2>&1; then
    omarchy plugin validate "${OMARCHY_PLUGINS}/isaque.ramtier" || true
    echo "To add to your bar: omarchy bar put isaque.ramtier --section right"
  fi
fi

echo
echo "Done! Try: ${PREFIX_BIN}/ramtier audit"
