#!/bin/sh
# MonitorLab agent installer for Linux and macOS (served by the hub at /download/install.sh).
# Upgrade an installed agent in place (keeps its enrollment): add --upgrade, no token needed.
# Usage: curl -fsSL https://HUB/download/install.sh | sudo sh -s -- --hub https://HUB --token TOKEN [--fingerprint FP] [--pin sha256//...]
set -eu

HUB=""; TOKEN=""; FP=""; PIN=""; UPGRADE=0
while [ $# -gt 0 ]; do
  case "$1" in
    --hub) HUB="$2"; shift 2 ;;
    --token) TOKEN="$2"; shift 2 ;;
    --token=*) TOKEN="${1#--token=}"; shift ;;
    --fingerprint) FP="$2"; shift 2 ;;
    --pin) PIN="$2"; shift 2 ;;
    --upgrade) UPGRADE=1; shift ;;
    *) echo "unknown option: $1" >&2; exit 1 ;;
  esac
done

if [ "$UPGRADE" = "1" ] && [ -z "$HUB" ]; then
  for c in /etc/monitorlab/agent.toml "/Library/Application Support/MonitorLab/agent.toml"; do
    [ -r "$c" ] && HUB=$(sed -n 's/^hub_url *= *"\(.*\)"/\1/p' "$c" | head -1) && break
  done
fi
if [ -z "$HUB" ] || { [ "$UPGRADE" != "1" ] && [ -z "$TOKEN" ]; }; then
  echo "usage: install.sh --hub URL --token TOKEN [--fingerprint FP] [--pin sha256//...]" >&2
  exit 1
fi
if [ "$(id -u)" != "0" ]; then
  echo "please run as root (sudo)" >&2
  exit 1
fi
command -v curl >/dev/null 2>&1 || { echo "curl is required" >&2; exit 1; }

case "$(uname -s)" in
  Darwin) OSNAME=macos ;;
  Linux)
    OSNAME=linux
    command -v systemctl >/dev/null 2>&1 || { echo "systemd is required" >&2; exit 1; }
    ;;
  *) echo "unsupported system: $(uname -s)" >&2; exit 1 ;;
esac

case "$(uname -m)" in
  x86_64|amd64) ARCH=amd64 ;;
  aarch64|arm64) ARCH=arm64 ;;
  *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;;
esac

HUB="${HUB%/}"
DEST=/tmp/monitorlab-agent.download.$$
echo "Downloading monitorlab-agent ($ARCH) from $HUB ..."
fetch() {
  if [ -n "$PIN" ]; then
    # Self-signed hub: skip CA validation but require the exact public key (pinned).
    curl -fsSL --retry 3 -k --pinnedpubkey "$PIN" -o "$DEST" "$HUB/download/monitorlab-agent-$OSNAME-$ARCH"
  else
    curl -fsSL --retry 3 -o "$DEST" "$HUB/download/monitorlab-agent-$OSNAME-$ARCH"
  fi
}
if ! fetch; then
  echo "" >&2
  echo "The hub has no monitorlab-agent-$OSNAME-$ARCH build yet." >&2
  if [ "$OSNAME" = "macos" ]; then
    echo "macOS agents are built on a Mac and uploaded once. On a Mac with Rust installed, from the repository root:" >&2
    echo "  HUB=$HUB EMAIL=<your hub login> ./deploy/build-macos-agent.sh" >&2
    echo "Then run this installer again." >&2
  fi
  exit 1
fi
chmod 0755 "$DEST"

if [ "$UPGRADE" = "1" ]; then
  "$DEST" upgrade
elif [ -n "$FP" ]; then
  "$DEST" install --hub "$HUB" --token="$TOKEN" --fingerprint "$FP"
else
  "$DEST" install --hub "$HUB" --token="$TOKEN"
fi
rm -f "$DEST"
echo "Done."
