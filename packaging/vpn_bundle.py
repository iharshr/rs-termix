"""Rules shared by the Windows and macOS VPN bundles. Downloads nothing."""
import re
import tarfile
from pathlib import PurePosixPath, PureWindowsPath

# The oldest OpenVPN release either bundle accepts. See the advisory notes in
# README.md before changing it.
OPENVPN_MINIMUM = (2, 7, 10)
# Every value or key in dependencies.json that still waits for the owner.
PLACEHOLDER = 'OWNER_MUST_'
# COPYING only names the licence and the OpenSSL exception; the GPL-2.0 text
# itself is in COPYRIGHT.GPL. Both ship.
OPENVPN_LICENCES = ('COPYING', 'COPYRIGHT.GPL')
# The installed, empty file that OPENSSL_CONF names for both VPN clients:
# vpn\\openssl.cnf on Windows, Contents/Resources/vpn/openssl.cnf on macOS.
OPENSSL_CONF = 'openssl.cnf'


def require_openvpn(version):
    """Accept an exact stable 2.7 release at or above the minimum."""
    match = re.fullmatch(r'2\.7\.([0-9]{1,3})', version or '')
    if not match or (2, 7, int(match[1])) < OPENVPN_MINIMUM:
        raise ValueError('OpenVPN must be a stable 2.7 release, at least '
                         + '.'.join(map(str, OPENVPN_MINIMUM)) + '.')


def unpinned(value, where=''):
    if isinstance(value, dict):
        found = []
        for key, item in value.items():
            path = f'{where}.{key}' if where else key
            if key.startswith(PLACEHOLDER):
                found.append(path)
            else:
                found.extend(unpinned(item, path))
        return found
    return [where] if isinstance(value, str) and value.startswith(PLACEHOLDER) else []


def require_pins(lock):
    """Fail the build, naming every missing pin, before anything is fetched."""
    missing = unpinned(lock)
    if missing:
        raise ValueError('The VPN bundle cannot be built: packaging/windows/dependencies.json '
                         'still has placeholders the owner must replace with verified values: '
                         + ', '.join(missing))
    require_openvpn(lock['openvpn']['version'])
    sections = [lock['openvpn'], *lock['drivers'].values()]
    for section in sections:
        digests = [section.get('artifact_sha256', section.get('sha256')),
                   section['source_sha256'], *section['files'].values()]
        if not section['files'] or not all(
                isinstance(d, str) and re.fullmatch('[0-9a-f]{64}', d) for d in digests):
            raise ValueError('Invalid SHA256 pin in dependencies.json.')
        if not all(str(section.get(key, 'https://')).startswith('https://')
                   for key in ('artifact_url', 'url', 'source_url')):
            raise ValueError('Downloads must use HTTPS.')
        for name in section['files']:
            if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._+-]*', name):
                raise ValueError('Pinned files must be plain file names.')


def write_openssl_conf(directory):
    path = directory / OPENSSL_CONF
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b'')
    path.chmod(0o644)


def licences(archive, output, required=()):
    """Copy licence texts from a source archive without extracting it."""
    found = set()
    with tarfile.open(archive) as source:
        for member in source:
            parts = PurePosixPath(member.name).parts
            if (len(parts) != 2 or not member.isfile() or member.size > 1024 * 1024
                    or not re.fullmatch(r'(?:copyright|copying|licen[cs]e|notice)[\w.-]*',
                                        parts[1], re.I)):
                continue
            output.mkdir(parents=True, exist_ok=True)
            with source.extractfile(member) as data:
                (output / parts[1]).write_bytes(data.read())
            found.add(parts[1])
    if not found or not set(required) <= found:
        raise ValueError('Licence texts are missing from ' + archive.name)


def require_protected_openssl(libraries):
    """Refuse an OpenSSL build that reads configuration or code from a folder
    an ordinary Windows user can create (CVE-2021-3606 and its relatives)."""
    seen = set()
    for library in libraries:
        for name, raw in re.findall(rb'(OPENSSLDIR|ENGINESDIR|MODULESDIR): "([^"\x00]{1,260})"',
                                    library.read_bytes()):
            path = PureWindowsPath(raw.decode('ascii', 'replace').replace('\\\\', '\\'))
            parts = [part.lower() for part in path.parts]
            if ('..' in parts or len(parts) < 2 or parts[0] != 'c:\\'
                    or parts[1] not in ('program files', 'program files (x86)', 'windows')
                    or parts[1:3] == ['windows', 'temp']):
                raise ValueError(f'{library.name}: {name.decode()} is outside the '
                                 'administrator-protected folders.')
            seen.add(name)
    if b'OPENSSLDIR' not in seen:
        raise ValueError('Cannot read the compiled-in OpenSSL folder of the bundled libraries.')
