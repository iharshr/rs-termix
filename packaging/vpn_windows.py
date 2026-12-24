#!/usr/bin/env python3
"""Build an unpublished x64 Windows VPN setup (Python, 7-Zip and Inno Setup 6)."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parent / 'windows'
LOCK = json.loads((ROOT / 'dependencies.json').read_text())
SOURCE_URL = 'https://gitlab.com/api/v4/projects/2335175/repository/archive.tar.gz?sha=' + LOCK['upstream_commit']
SOURCES = {
    'openconnect-source.tar.gz': (SOURCE_URL, 'ae86e5387e507a28b0765cb75c923d4bdfe86c5bf12b37874eb4055646293a09'),
    'wintun.zip': ('https://www.wintun.net/builds/wintun-0.14.1.zip', '07c256185d6ee3652e09fa55c0b673e2624b565e02c4b9091c79ca7d2f24ef51'),
}


def verify(path, expected):
    if hashlib.sha256(Path(path).read_bytes()).hexdigest() != expected:
        raise ValueError('SHA256 mismatch: ' + str(path))


def fetch(url, checksum, destination):
    with urllib.request.urlopen(url, timeout=120) as response:
        with destination.open('wb') as output:
            shutil.copyfileobj(response, output)
    verify(destination, checksum)


def validate_payload(directory):
    for name, checksum in LOCK['files'].items():
        verify(directory / name, checksum)
    # No unlisted DLL, plugin or executable may enter the service's search path.
    return [directory / name for name in sorted(LOCK['files'])]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--version', required=True)
    args = parser.parse_args()
    if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+(?:[.-][A-Za-z0-9.-]+)?', args.version):
        parser.error('version must be a semantic version with safe characters')
    binary, output = args.binary.resolve(strict=True), args.output.resolve()
    if output.suffix.lower() != '.exe':
        parser.error('output must end in .exe')
    if os.name != 'nt':
        parser.error('native setup compilation requires Windows')
    seven = shutil.which('7z') or r'C:\Program Files\7-Zip\7z.exe'
    iscc = shutil.which('ISCC') or r'C:\Program Files (x86)\Inno Setup 6\ISCC.exe'
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='rs-termix-vpn-') as work:
        stage = Path(work)
        archive = stage / 'upstream.zip'
        fetch(LOCK['artifact_url'], LOCK['artifact_sha256'], archive)
        with zipfile.ZipFile(archive) as source:
            installer = stage / 'upstream.exe'
            installer.write_bytes(source.read(LOCK['installer']))
        verify(installer, LOCK['installer_sha256'])
        payload = stage / 'extracted'
        subprocess.run([seven, 'x', '-y', '-o' + str(payload), str(installer)], check=True)
        vpn = stage / 'vpn'
        vpn.mkdir()
        for path in validate_payload(payload):
            shutil.copyfile(path, vpn / path.name)
        shutil.copyfile(binary, stage / 'rs-termix.exe')
        notices = stage / 'notices'
        notices.mkdir()
        source_dir = stage / 'sources'
        source_dir.mkdir()
        for name, (url, checksum) in SOURCES.items():
            fetch(url, checksum, source_dir / name)
        with zipfile.ZipFile(source_dir / 'wintun.zip') as source:
            (notices / 'Wintun-LICENSE.txt').write_bytes(source.read('wintun/LICENSE.txt'))
            (notices / 'Wintun-README.md').write_bytes(source.read('wintun/README.md'))
        with tarfile.open(source_dir / 'openconnect-source.tar.gz') as source:
            for member in source.getmembers():
                if member.name.endswith('/COPYING.LGPL'):
                    (notices / 'OpenConnect-COPYING.LGPL').write_bytes(source.extractfile(member).read())
        shutil.copyfile(ROOT / 'NOTICES.md', notices / 'NOTICES.md')
        shutil.copyfile(ROOT / 'dependencies.json', notices / 'dependencies.json')
        shutil.copyfile(ROOT / 'NOTICES.md', source_dir / 'NOTICES.md')
        shutil.copyfile(ROOT / 'dependencies.json', source_dir / 'dependencies.json')
        shutil.copyfile(ROOT / 'service.ps1', stage / 'service.ps1')
        # Validate the Authenticode chain on the exact upstream driver before bundling.
        powershell = Path(os.environ['SystemRoot']) / 'System32/WindowsPowerShell/v1.0'
        subprocess.run([str(powershell / 'powershell.exe'), '-NoProfile', '-NonInteractive',
                        '-ExecutionPolicy', 'RemoteSigned', '-File', str(ROOT / 'verify-driver.ps1'),
                        '-Path', str(vpn / 'wintun.dll')],
                       env={**os.environ, 'PSModulePath': str(powershell / 'Modules')}, check=True)
        subprocess.run([iscc, '/DStage=' + str(stage), '/DVersion=' + args.version,
                        '/DOutputDir=' + str(output.parent), '/DOutputName=' + output.stem,
                        str(ROOT / 'setup.iss')], check=True)
        with tarfile.open(output.with_name(output.stem + '-sources.tar.gz'), 'w:gz') as bundle:
            bundle.add(source_dir, arcname='sources')
        output.with_suffix('.redistribution-pending.json').write_text(json.dumps({
            'redistribution_approved': False, 'reason': 'Transitive runtime DLL corresponding sources and notices remain unverified.',
            'setup_sha256': hashlib.sha256(output.read_bytes()).hexdigest(),
        }, indent=2) + '\n')


if __name__ == '__main__':
    main()
