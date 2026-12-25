"""Build an unsigned native VPN-enabled pkg; never install or execute as root.

Prerequisites: native macOS runner, Xcode command line tools, Python 3.11+,
`brew install openconnect`. The target needs neither Homebrew nor MacPorts.
Deployment minimum is the maximum LC_BUILD_VERSION/LC_VERSION_MIN_MACOSX
of all shipped Mach-O files (not an assumed minimum from the Rust executable).
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import re
import shutil
import subprocess
import tarfile
import tempfile

import check_sso
import vpn_bundle

APP = Path('Library/rs-termix/rs-termix.app/Contents')
LABEL = 'io.github.rs-termix.vpn'
SOCKET = f'/var/run/{LABEL}.sock'
ROOT = Path(__file__).resolve().parent.parent
# The exact release bundled; keep equal to windows/dependencies.json.
OPENVPN_VERSION = '2.7.10'


def run(*args):
    return subprocess.check_output([str(a) for a in args], text=True)


def dependencies(path):
    return [line.strip().split(' (compatibility')[0] for line in run('otool', '-L', path).splitlines()[1:]]


def rpaths(path):
    lines = run('otool', '-l', path).splitlines()
    return [lines[i + 2].strip().split('path ', 1)[1].split(' (offset')[0]
            for i, line in enumerate(lines) if line.strip() == 'cmd LC_RPATH']


def resolve(reference, image, executable, inherited=()):
    if reference.startswith(('/usr/lib/', '/System/Library/')):
        return None
    candidates = [reference]
    if reference.startswith('@rpath/'):
        candidates = [p + reference[len('@rpath'):] for p in (*rpaths(image), *inherited)]
    for candidate in candidates:
        candidate = candidate.replace('@loader_path', str(image.parent)).replace('@executable_path', str(executable.parent))
        if '@' not in candidate and Path(candidate).is_file():
            return Path(candidate).resolve()
    raise RuntimeError(f'Unresolved dependency {reference} in {image}')


def minimum_version(images):
    versions = [(12, 0)]
    for image in images:
        text = run('otool', '-l', image)
        command = None
        for line in text.splitlines():
            fields = line.strip().split()
            if len(fields) == 2 and fields[0] == 'cmd':
                command = fields[1]
            if len(fields) == 2 and ((command == 'LC_BUILD_VERSION' and fields[0] == 'minos')
                                     or (command == 'LC_VERSION_MIN_MACOSX' and fields[0] == 'version')):
                versions.append(tuple(map(int, fields[1].split('.'))))
    return '.'.join(map(str, max(versions)))


def copy(source, destination, mode=0o755):
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, destination)
    destination.chmod(mode)


def bundle_images(executables, libdir, arch, cellar):
    """Copy transitive non-system dependencies and rewrite every load command.

    Resolve from original images before rewriting so loader-relative paths remain
    meaningful. Reject filename collisions instead of silently mixing versions.
    """
    pending = [(Path(src).resolve(), dest, Path(src).resolve(), ()) for src, dest in executables]
    mapped = {src: dest for src, dest, _, _ in pending}
    formulae = set()
    all_images = []
    names = {}
    while pending:
        source, destination, executable, inherited = pending.pop()
        copy(source, destination)
        run('lipo', destination, '-verify_arch', arch)
        all_images.append(destination)
        try:
            formulae.add(source.relative_to(cellar).parts[0])
        except ValueError:
            if destination.parent == libdir:
                raise RuntimeError(f'Non-system dependency outside Homebrew Cellar: {source}')
        search = tuple(p.replace('@loader_path', str(source.parent)).replace('@executable_path', str(executable.parent)) for p in rpaths(source)) + tuple(inherited)
        identities = run('otool', '-D', source).splitlines()[1:]
        for reference in dependencies(source):
            if reference in identities:
                continue
            resolved = resolve(reference, source, executable, inherited)
            if resolved is None:
                continue
            # A dylib lists its own LC_ID_DYLIB in otool -L output.
            if resolved == source:
                continue
            if resolved not in mapped:
                name = resolved.name
                if name in names and names[name] != resolved:
                    raise RuntimeError(f'Duplicate dylib basename: {name}')
                names[name] = resolved
                mapped[resolved] = libdir / name
                pending.append((resolved, mapped[resolved], executable, search))
            relative = os.path.relpath(mapped[resolved], destination.parent)
            run('install_name_tool', '-change', reference, '@loader_path/' + relative, destination)
        # Strip build-runner rpaths so a privileged process never searches brew.
        for path in rpaths(destination):
            run('install_name_tool', '-delete_rpath', path, destination)
        if destination.parent == libdir:
            run('install_name_tool', '-id', '@loader_path/' + destination.name, destination)
    return all_images, formulae


def verify_relocated(images):
    for image in images:
        for reference in dependencies(image):
            if not reference.startswith(('/usr/lib/', '/System/Library/', '@loader_path/')):
                raise RuntimeError(f'External dependency after relocation: {reference}')
            if reference.startswith('@loader_path/'):
                resolved = (image.parent / reference[len('@loader_path/'):]).resolve(strict=True)
                if resolved not in {p.resolve() for p in images}:
                    raise RuntimeError(f'Dependency escapes bundled images: {reference}')
        if rpaths(image):
            raise RuntimeError(f'External rpath after relocation: {image}')


def require_formula(info):
    """Homebrew must offer exactly the pinned OpenVPN release."""
    version = json.loads(info)['formulae'][0]['versions']['stable']
    vpn_bundle.require_openvpn(version)
    if version != OPENVPN_VERSION:
        raise ValueError(f'Homebrew has OpenVPN {version}; this package pins {OPENVPN_VERSION}. '
                         'Review the new release, then update the pin.')


def dns_updown(keg):
    """The DNS hook installed by the verified bottle, never an edited etc copy."""
    keg = keg.resolve(strict=True)
    found = {p.resolve() for p in keg.rglob('dns-updown') if p.is_file()}
    if len(found) != 1 or not next(iter(found)).is_relative_to(keg):
        raise RuntimeError('Expected exactly one dns-updown script in the OpenVPN keg')
    script = found.pop()
    if any(path in script.read_text() for path in ('/opt/homebrew', '/usr/local')):
        raise RuntimeError('dns-updown contains an external Homebrew path')
    return script


def is_notice(name):
    """Whether a collected source file is installed beside the app."""
    return (Path(name).suffix in ('.json', '.txt', '.md') or 'LICENSE' in name or 'COPYING' in name
            or re.match(r'(?:licen[cs]e|copying|copyright|notice)', name, re.I) is not None)


def install_notices(sources, notices):
    for file in sources.rglob('*'):
        if file.is_file() and is_notice(file.name):
            copy(file, notices / file.relative_to(sources), 0o644)


def launch_plist():
    return {'Label': LABEL, 'ProgramArguments': ['/' + str(APP / 'MacOS/rs-termix'), '--vpn-service'],
            'UserName': 'root', 'GroupName': 'wheel', 'WorkingDirectory': '/',
            # A bundled OpenSSL must not read configuration from a Homebrew folder.
            'EnvironmentVariables': {'PATH': '/usr/bin:/bin:/usr/sbin:/sbin', 'LC_ALL': 'C',
                                     'OPENSSL_CONF': '/dev/null'},
            'Sockets': {'VPN': {'SockFamily': 'Unix', 'SockType': 'stream',
                                'SockPathName': SOCKET, 'SockPathMode': 0o666}},
            # The broker's slowest clean stop takes about 21 s (signal, interrupt, then kill); launchd's
            # default limit of 20 s would kill it first and leave routes or DNS changed.
            'ExitTimeOut': 30,
            'ProcessType': 'Interactive', 'Umask': 0o077}


def build(binary, output, version):
    if platform.system() != 'Darwin':
        raise RuntimeError('Build on a native macOS runner')
    if not re.fullmatch(r'\d+\.\d+\.\d+(?:\.\d+)?', version):
        raise ValueError('pkg version must contain three or four numeric components')
    binary = binary.resolve(strict=True)
    output = output.resolve()
    output.parent.mkdir(parents=True, exist_ok=True)
    cellar = Path(run('brew', '--cellar').strip()).resolve()
    oc = Path(run('brew', '--prefix', 'openconnect').strip()) / 'bin/openconnect'
    require_formula(run('brew', 'info', '--json=v2', '--formula', 'openvpn'))
    openvpn_keg = Path(run('brew', '--prefix', 'openvpn').strip()).resolve(strict=True)
    ovpn = openvpn_keg / 'sbin/openvpn'
    arch = 'arm64' if platform.machine() == 'arm64' else 'x86_64'
    with tempfile.TemporaryDirectory(prefix='rs-termix-vpn-pkg-') as temporary:
        temp = Path(temporary)
        payload = temp / 'payload'
        contents = payload / APP
        vpn = contents / 'Resources/vpn'
        images, formulae = bundle_images([(binary, contents / 'MacOS/rs-termix'),
                                          (oc, vpn / 'openconnect'),
                                          (ovpn, vpn / 'openvpn')], vpn / 'lib', arch, cellar)
        verify_relocated(images)
        formulae.update(('openconnect', 'openvpn'))
        copy(dns_updown(openvpn_keg), vpn / 'dns-updown')
        vpn_bundle.write_openssl_conf(vpn)
        minimum = minimum_version(images)

        with (contents / 'Info.plist').open('wb') as handle:
            plistlib.dump({'CFBundleName': 'rs-termix', 'CFBundleIdentifier': 'io.github.rs-termix.desktop',
                          'CFBundleExecutable': 'rs-termix', 'CFBundlePackageType': 'APPL',
                          'CFBundleVersion': version, 'CFBundleShortVersionString': version,
                          'LSMinimumSystemVersion': minimum, 'NSHighResolutionCapable': True}, handle)
        notices = contents / 'Resources/Notices'
        notices.mkdir(parents=True)
        copy(ROOT / 'crates/runtime/fonts/OFL.txt', notices / 'OFL.txt', 0o644)
        sources = temp / 'sources'
        sources.mkdir()
        from vpn_macos_sources import collect
        collect(formulae, sources)
        # Use the hash-verified formula resource, never the editable etc copy.
        verified_script = sources / 'openconnect' / 'vpnc-script'
        copy(verified_script, vpn / 'vpnc-script')
        if any(path in verified_script.read_text() for path in ('/opt/homebrew', '/usr/local')):
            raise RuntimeError('vpnc-script contains an external Homebrew path')
        # Collector supplies verified exact-version source, licenses and metadata.
        install_notices(sources, notices)
        (notices / 'README.txt').write_text('OpenConnect is an independent LGPL-2.1 executable.\n'
            'OpenVPN is an independent GPL-2.0 executable with an OpenSSL exception.\n'
            'https://www.infradead.org/openconnect/\nhttps://gitlab.com/openconnect/vpnc-scripts\n'
            'https://github.com/OpenVPN/openvpn\n'
            'Exact corresponding sources, Homebrew formulae/patches and dependency notices accompany this package in the -sources.tar.gz archive.\n')
        with tarfile.open(output.with_name(output.stem + '-sources.tar.gz'), 'w:gz') as archive:
            archive.add(sources, arcname='sources')
        for image in reversed(images):
            run('codesign', '--force', '--sign', '-', image)
        check_sso.check(vpn / 'openconnect')
        manifest = [{'path': '/' + str(file.relative_to(payload)),
                     'sha256': hashlib.sha256(file.read_bytes()).hexdigest()}
                    for file in sorted(vpn.rglob('*')) if file.is_file()]
        (notices / 'runtime-manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
        applications = payload / 'Applications'
        applications.mkdir()
        (applications / 'rs-termix.app').symlink_to('/Library/rs-termix/rs-termix.app')
        run('codesign', '--force', '--sign', '-', contents.parent)
        run('codesign', '--verify', '--deep', '--strict', contents.parent)
        plist = payload / f'Library/LaunchDaemons/{LABEL}.plist'
        plist.parent.mkdir(parents=True)
        with plist.open('wb') as handle:
            plistlib.dump(launch_plist(), handle)
        scripts = temp / 'scripts'
        scripts.mkdir()
        for name in ('preinstall', 'postinstall'):
            copy(ROOT / 'packaging/macos' / name, scripts / name)
        # No package payload is writable by a non-root user after installation.
        for directory in [payload, *[p for p in payload.rglob('*') if p.is_dir() and not p.is_symlink()]]:
            directory.chmod(0o755)
        component_plist = temp / 'components.plist'
        run('pkgbuild', '--analyze', '--root', payload, component_plist)
        with component_plist.open('rb') as handle:
            components = plistlib.load(handle)
        for component in components:
            component['BundleIsRelocatable'] = False
            component['BundleHasStrictIdentifier'] = True
        with component_plist.open('wb') as handle:
            plistlib.dump(components, handle)
        run('pkgbuild', '--root', payload, '--component-plist', component_plist,
            '--scripts', scripts, '--ownership', 'recommended',
            '--identifier', LABEL, '--version', version, '--install-location', '/', temp / 'component.pkg')
        distribution = temp / 'distribution.xml'
        distribution.write_text(f'''<?xml version="1.0"?><installer-gui-script minSpecVersion="2">
<title>rs-termix</title><options customize="never" require-scripts="false" hostArchitectures="{arch}"/>
<allowed-os-versions><os-version min="{minimum}"/></allowed-os-versions>
<domains enable_localSystem="true" enable_currentUserHome="false" enable_anywhere="false"/>
<choices-outline><line choice="default"/></choices-outline><choice id="default" visible="false"><pkg-ref id="{LABEL}"/></choice>
<pkg-ref id="{LABEL}" version="{version}">component.pkg</pkg-ref></installer-gui-script>''')
        run('productbuild', '--distribution', distribution, '--package-path', temp, output)
        print(json.dumps({'package': str(output), 'minimum_macos': minimum, 'architecture': arch,
                          'formulae': sorted(formulae)}))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--version', required=True)
    args = parser.parse_args()
    build(args.binary, args.output, args.version)
