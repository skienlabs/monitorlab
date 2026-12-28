#!/bin/sh
# Build the MonitorLab agent on a Mac and upload it to your hub, so Macs can install and self-update.
# Run from the repository root on the Mac:
#   HUB=https://monitorlab.example.com EMAIL=you@example.com ./deploy/build-macos-agent.sh
# (asks for the password; the account needs the "Manage servers" permission)
set -eu
: "${HUB:?set HUB to the hub URL}"
: "${EMAIL:?set EMAIL to your hub login}"
command -v cargo >/dev/null 2>&1 || { echo "Rust is required: https://rustup.rs" >&2; exit 1; }
printf "Hub password for %s: " "$EMAIL"; stty -echo; IFS= read -r PASSWORD; stty echo; echo

# Sign in before the build, so a typing mistake does not cost ten minutes.
JAR=$(mktemp); trap 'rm -f "$JAR"' EXIT
esc() { printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g'; }
CODE=$(printf '{"email":"%s","password":"%s"}' "$(esc "$EMAIL")" "$(esc "$PASSWORD")" |
  curl -sS -o /dev/null -w '%{http_code}' -c "$JAR" -H 'content-type: application/json' -H 'x-monitorlab-csrf: 1' --data-binary @- "$HUB/api/auth/login")
case "$CODE" in
  200) echo "Signed in." ;;
  401) echo "The hub does not accept this email and password. Use the ones you sign in to $HUB with." >&2; exit 1 ;;
  429) echo "Too many failed attempts. Wait 5 minutes and run this again." >&2; exit 1 ;;
  *) echo "Sign-in failed: the hub answered $CODE." >&2; exit 1 ;;
esac

# The figures read from macOS can only be checked on a Mac.
cargo test --locked -p monitorlab-agent --lib macos -- --test-threads=1

rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release --locked -p monitorlab-agent --target aarch64-apple-darwin
cargo build --release --locked -p monitorlab-agent --target x86_64-apple-darwin

for pair in "aarch64-apple-darwin:monitorlab-agent-macos-arm64" "x86_64-apple-darwin:monitorlab-agent-macos-amd64"; do
  target=${pair%%:*}; name=${pair##*:}
  echo "Uploading $name ..."
  curl -fsS -b "$JAR" -X PUT -H 'x-monitorlab-csrf: 1' -H 'content-type: application/octet-stream' \
    --data-binary "@target/$target/release/monitorlab-agent" "$HUB/api/agent-binaries/$name"
  echo
done
echo "Done. Servers & agents -> Add server -> macOS now offers the installer."
