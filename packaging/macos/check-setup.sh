#!/bin/bash
# Only for a fresh, disposable GitHub-hosted macOS runner. Never run locally.
set -euo pipefail
if [[ "${GITHUB_ACTIONS:-}" != true || "${RUNNER_ENVIRONMENT:-}" != github-hosted || "${RUNNER_OS:-}" != macOS || "$(uname -s)" != Darwin ]]; then
    echo 'Setup checks require a disposable GitHub-hosted macOS runner.' >&2
    exit 1
fi
[[ $# == 1 && -f "$1" ]] || { echo 'Usage: check-setup.sh PATH.pkg' >&2; exit 1; }
pkg="$1"
app=/Library/rs-termix/rs-termix.app/Contents/MacOS/rs-termix
vpn=/Library/rs-termix/rs-termix.app/Contents/Resources/vpn
oc="$vpn/openconnect"
ovpn="$vpn/openvpn"
label=io.github.rs-termix.vpn
plist=/Library/LaunchDaemons/io.github.rs-termix.vpn.plist
socket=/private/var/run/io.github.rs-termix.vpn.sock
# Never change a machine that already has an installation or a path collision.
for path in /Library/rs-termix /Applications/rs-termix.app "$plist" "$socket"; do
    if [[ -e "$path" || -L "$path" ]]; then
        echo 'Skipping setup check: prior installation or path collision.'
        exit 0
    fi
done
if /usr/sbin/pkgutil --pkg-info "$label" >/dev/null 2>&1; then
    echo 'Skipping setup check: prior package receipt.'
    exit 0
fi
installed=false
cleanup() {
    if [[ "$installed" == true ]]; then
        sudo /bin/launchctl bootout "system/$label" 2>/dev/null || true
        sudo /bin/rm -f "$plist" "$socket"
        sudo /bin/rm -rf /Library/rs-termix
        # Only remove the shortcut if it still points to our protected app.
        if [[ -L /Applications/rs-termix.app && "$(readlink /Applications/rs-termix.app)" == /Library/rs-termix/rs-termix.app ]]; then
            sudo /bin/rm -f /Applications/rs-termix.app
        fi
        sudo /usr/sbin/pkgutil --forget "$label" >/dev/null 2>&1 || true
    fi
}
trap cleanup EXIT
# Enable cleanup even when Installer fails after partially writing the payload.
installed=true
sudo /usr/sbin/installer -pkg "$pkg" -target /
/bin/launchctl print "system/$label"
"$oc" --version
options=$("$oc" --help 2>&1 || true)
[[ "$options" == *--external-browser* ]]
# The exit status of --version differs between releases; check the banner.
banner=$("$ovpn" --version 2>&1 || true)
[[ "$banner" == "OpenVPN 2.7."* ]]
# Everything root runs for a tunnel belongs to root and nobody else can write it.
for file in "$oc" "$ovpn" "$vpn/vpnc-script" "$vpn/dns-updown"; do
    [[ -f "$file" && ! -L "$file" && -x "$file" ]]
    [[ "$(/usr/bin/stat -f '%u:%Lp' "$file")" == '0:755' ]]
done
# The empty file OPENSSL_CONF names, and the licence texts of OpenVPN.
conf="$vpn/openssl.cnf"
[[ -f "$conf" && ! -L "$conf" && ! -s "$conf" ]]
[[ "$(/usr/bin/stat -f '%u:%Lp' "$conf")" == '0:644' ]]
for licence in COPYING COPYRIGHT.GPL; do
    [[ -s "${vpn%/vpn}/Notices/openvpn/$licence" ]]
done
"$app" --version
probe() {
    local console_uid result
    console_uid=$(/usr/bin/stat -f %u /dev/console)
    result=$(mktemp)
    if [[ "$console_uid" != 0 && "$console_uid" == "$(id -u)" ]]; then
        "$app" --check-vpn >"$result" 2>&1 || { cat "$result"; rm -f "$result"; return 1; }
        cat "$result"
    else
        # A noninteractive/background runner must be denied before any tunnel.
        if "$app" --check-vpn >"$result" 2>&1; then
            echo 'Unexpected authorization of a non-console user.' >&2
            rm -f "$result"
            return 1
        fi
        cat "$result"
        /usr/bin/grep -q 'VPN service rejected client' "$result" || { rm -f "$result"; return 1; }
    fi
    rm -f "$result"
}
probe
# Reinstall the identical package to exercise protected in-place upgrades.
sudo /usr/sbin/installer -pkg "$pkg" -target /
/bin/launchctl print "system/$label"
probe
cleanup
installed=false
[[ ! -e /Library/rs-termix && ! -e "$plist" && ! -e "$socket" ]]
if /bin/launchctl print "system/$label" >/dev/null 2>&1; then
    echo 'Service still registered after removal.' >&2
    exit 1
fi
echo 'Disposable macOS setup, probe, upgrade and removal checks passed.'
