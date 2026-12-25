#!/usr/bin/env bash
# Build from native repository packages in isolated disposable OS containers.
set -euo pipefail
[[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted && ${RUNNER_OS:-} == Linux ]]
stage=$(mktemp -d)
python - "$1" "$stage" <<'PY'
import sys, tomllib
from pathlib import Path
sys.path.insert(0, 'packaging')
import package
version = tomllib.loads(Path('crates/runtime/Cargo.toml').read_text())['package']['version']
out = Path(sys.argv[2])
package.linux_packages(Path(sys.argv[1]).resolve(), version, out/'staging', out)
PY
for image in ubuntu:24.04 debian:trixie fedora:43; do
    echo "::group::VPN setup on $image"
    docker run --rm -i -v "$stage:/packages:ro" -v "$PWD/packaging:/fixture:ro" "$image" /bin/bash -se <<'SH'
export DEBIAN_FRONTEND=noninteractive
if command -v apt-get >/dev/null; then
    apt-get update -qq
    apt-get install --no-install-recommends -y python3 ca-certificates
    set -- /packages/*.deb
else
    dnf5 -y install python3 dnf5-plugins
    set -- /packages/*.rpm
fi
python3 /fixture/vpn_linux.py --package "$1" --output /tmp/vpn.run
/tmp/vpn.run --info
# Headless containers have no polkit session. Use the native install command
# directly as container root. The desktop entry point itself refuses root.
python3 -B - <<'PY'
from pathlib import Path
import sys, subprocess, tempfile, zipfile
sys.path.insert(0, '/fixture')
import vpn_linux as v
with zipfile.ZipFile('/tmp/vpn.run') as z, tempfile.TemporaryDirectory() as tmp:
    m = v.read_manifest(z)
    assert all(m[k] == x for k, x in v.host().items())
    paths = v.unpack(z, m, Path(tmp))
    cmd = v.install_command(paths, m['format'], False)
    assert cmd[0] == '/usr/bin/pkexec'
    subprocess.run(cmd[1:], check=True)
    assert all(v.installed(pkg, m['format']) for pkg in m['packages'])
PY
# --check-vpn fails if the NetworkManager OpenConnect plugin or client is missing.
# A missing OpenVPN plugin is only named in its output, so check it and the client here.
/usr/bin/rs-termix --check-vpn
test -x /usr/bin/secret-tool
command -v openvpn
find /usr/lib /usr/libexec /usr/lib64 -name nm-openvpn-service 2>/dev/null | grep -q .
SH
    echo '::endgroup::'
done
