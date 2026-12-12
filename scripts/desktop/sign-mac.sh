#!/bin/bash
# GitHub-hosted, ephemeral runner. Raw credentials are present in this step only.
set -eu
if [[ -z "${MAC_P12}${MAC_P12_PASSWORD}${APPLE_ID}${APPLE_PASSWORD}${APPLE_TEAM_ID}" ]]; then
  echo "No Developer ID configured. Building without notarization."
  exit 0
fi
: "${MAC_P12:?}" "${MAC_P12_PASSWORD:?}" "${APPLE_ID:?}" "${APPLE_PASSWORD:?}" "${APPLE_TEAM_ID:?}"
umask 077
keychain="$RUNNER_TEMP/bridge.keychain-db"
p12=$(mktemp "$RUNNER_TEMP/bridge.XXXXXXXX")
trap 'rm -f "$p12"' EXIT
printf '%s' "$MAC_P12" | base64 -D > "$p12"
pass=$(openssl rand -hex 32)
security create-keychain -p "$pass" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$pass" "$keychain"
security import "$p12" -k "$keychain" -P "$MAC_P12_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple: -s -k "$pass" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain" "$HOME/Library/Keychains/login.keychain-db"
security default-keychain -d user -s "$keychain"
identity=$(security find-identity -v -p codesigning "$keychain" | awk '/Developer ID Application:/ {print $2; exit}')
[[ "$identity" =~ ^[0-9A-Fa-f]{40}$ ]]
xcrun notarytool store-credentials bridge --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID"
codesign --force --timestamp --options runtime --sign "$identity" source/target/release/dl
codesign --verify --strict source/target/release/dl
echo "MAC_IDENTITY=$identity" >> "$GITHUB_ENV"
