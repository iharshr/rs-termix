#!/usr/bin/env python3
"""Build a distro-matched x86_64 VPN .run: native app and signed distro packages.

Requires Python 3.11+ and pkexec on the destination desktop.
Build in a clean matching Ubuntu/Debian or Fedora (DNF5) environment with fresh
signed repository metadata. This script never installs build prerequisites.
APT download authenticates package hashes against signed repository metadata;
Fedora downloads are additionally checked with rpmkeys against installed keys.
The output is a Python zipapp; python3 FILE.run --info inspects its manifest.
Only the native package manager is elevated at installation, once via pkexec.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import zipfile

MAX_PACKAGE = 512 * 1024 * 1024
ENV = {'PATH': '/usr/sbin:/usr/bin:/sbin:/bin', 'LANG': 'C', 'LC_ALL': 'C'}
AUTH = ['-o', 'Acquire::AllowInsecureRepositories=false', '-o',
        'APT::Get::AllowUnauthenticated=false']
VERSION = re.compile(r'[A-Za-z0-9.+:~^_-]{1,200}\Z')


def run(args, *, cwd=None, check=True):
    return subprocess.run([str(arg) for arg in args], cwd=cwd, env=ENV,
                          text=True, capture_output=True, check=check)


def host():
    """Read os-release as data, never source it as shell code."""
    values = {}
    for line in Path('/etc/os-release').read_text().splitlines():
        if '=' in line and not line.startswith('#'):
            key, value = line.split('=', 1)
            parsed = shlex.split(value)
            if len(parsed) == 1:
                values[key] = parsed[0]
    distro, version = values.get('ID'), values.get('VERSION_ID', '')
    if (platform.system() != 'Linux' or platform.machine() != 'x86_64'
            or distro not in ('ubuntu', 'debian', 'fedora')
            or not re.fullmatch(r'[0-9]+(?:\.[0-9]+)*', version)):
        raise ValueError('Requires x86_64 Ubuntu, Debian or Fedora with VERSION_ID.')
    if distro == 'fedora' and int(version.split('.')[0]) < 41:
        raise ValueError('Fedora 41+ with DNF5 is required.')
    return {'distro': distro, 'version': version, 'arch': 'x86_64',
            'format': 'rpm' if distro == 'fedora' else 'deb'}


def expected_names(kind):
    plugin = 'NetworkManager-' if kind == 'rpm' else 'network-manager-'
    return ['rs-termix', 'openconnect', plugin + 'openconnect', 'openvpn', plugin + 'openvpn']


def metadata(path, kind):
    if kind == 'deb':
        fields = [run(['/usr/bin/dpkg-deb', '-f', path, field]).stdout.strip()
                  for field in ('Package', 'Version', 'Architecture')]
    else:
        fields = run(['/usr/bin/rpm', '-qp', '--queryformat',
                      '%{NAME}\n%{EPOCHNUM}:%{VERSION}-%{RELEASE}\n%{ARCH}\n', path]).stdout.splitlines()
    if len(fields) != 3:
        raise ValueError('Invalid native package metadata.')
    name, version, arch = fields
    if name not in expected_names(kind) or not VERSION.fullmatch(version):
        raise ValueError('Unexpected package name or version.')
    if arch != ('amd64' if kind == 'deb' else 'x86_64'):
        raise ValueError('Only native x86_64 packages may be bundled.')
    return {'name': name, 'version': version, 'arch': arch}


def signature(path):
    result = run(['/usr/bin/rpmkeys', '--checksig', '--verbose', path])
    report = result.stdout + result.stderr
    # RPM 6 prints "OpenPGP ... signature, key fingerprint: ...: OK".
    # Require OK on a signature line itself, never a digest alone.
    if (not re.search(r'(?im)^\s*(?:header )?[^\n:]*\bsignature\b[^\n]*:\s*OK\s*$', report)
            or re.search(r'(?i)\b(?:NOKEY|NOT OK|NOTTRUSTED|BAD|UNTRUSTED|NOTFOUND)\b', report)):
        raise ValueError('Distro RPM signature is missing or untrusted.')


def digest(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def download(directory, kind):
    names = expected_names(kind)[1:]
    if kind == 'deb':
        run(['/usr/bin/apt-get', *AUTH, 'download', *[name + ':amd64' for name in names]], cwd=directory)
    else:
        run(['/usr/bin/dnf5', '--repo=fedora', '--repo=updates',
             '--setopt=cachedir=' + str(directory / 'cache'), '--setopt=logdir=' + str(directory),
             'download', '--arch=x86_64', '--destdir=' + str(directory), *names])
    packages = list(directory.glob('*.' + kind))
    found = {}
    for path in packages:
        item = metadata(path, kind)
        if item['name'] not in names or item['name'] in found:
            raise ValueError('Unexpected or duplicate downloaded package.')
        if kind == 'rpm':
            signature(path)
        found[item['name']] = path
    if set(found) != set(names):
        raise ValueError('Distro download did not provide both VPN clients and NetworkManager plugins.')
    return [found[name] for name in names]


def build(package, output):
    target = host()
    kind = target['format']
    package = package.resolve(strict=True)
    if package.suffix != '.' + kind or metadata(package, kind)['name'] != 'rs-termix':
        raise ValueError('App package must match this build distribution and architecture.')
    output = output.absolute()
    if output.exists():
        raise ValueError('Output already exists; choose a new filename.')
    with tempfile.TemporaryDirectory(prefix='rs-termix-vpn-build-') as temporary:
        directory = Path(temporary)
        packages = [package, *download(directory, kind)]
        manifest = {'schema': 1, **target, 'packages': []}
        for index, path in enumerate(packages):
            size = path.stat().st_size
            if not 0 < size <= MAX_PACKAGE:
                raise ValueError('Invalid package size.')
            manifest['packages'].append({**metadata(path, kind), 'file': f'package-{index}.{kind}',
                                         'sha256': digest(path), 'size': size})
        staged = directory / 'installer.run'
        with staged.open('wb') as stream:
            stream.write(b'#!/usr/bin/python3\n')
        with zipfile.ZipFile(staged, 'a', compression=zipfile.ZIP_STORED) as archive:
            archive.writestr('__main__.py', Path(__file__).read_bytes())
            archive.writestr('manifest.json', json.dumps(manifest, sort_keys=True))
            for item, path in zip(manifest['packages'], packages):
                archive.write(path, item['file'])
        # A new artifact's executable bit only; no installed system permissions.
        staged.chmod(0o755)
        output.parent.mkdir(parents=True, exist_ok=True)
        # Exclusive creation avoids replacing a pre-existing file or symlink.
        with output.open('xb') as destination:
            try:
                with staged.open('rb') as source:
                    shutil.copyfileobj(source, destination)
            except BaseException:
                output.unlink()
                raise
        output.chmod(0o755)
    return manifest


def read_manifest(archive):
    entry = archive.getinfo('manifest.json')
    if entry.file_size > 1024 * 1024:
        raise ValueError('Oversized manifest.')
    manifest = json.loads(archive.read(entry))
    if not isinstance(manifest, dict):
        raise ValueError('Invalid installer manifest.')
    if manifest.get('schema') != 1 or manifest.get('format') not in ('deb', 'rpm'):
        raise ValueError('Unsupported installer manifest.')
    kind = manifest['format']
    packages = manifest.get('packages', [])
    if not isinstance(packages, list) or len(packages) != len(expected_names(kind)):
        raise ValueError('Installer does not contain the expected native packages.')
    for index, (item, name) in enumerate(zip(packages, expected_names(kind))):
        if (not isinstance(item, dict) or item.get('name') != name
                or item.get('file') != f'package-{index}.{kind}'
                or not isinstance(item.get('version'), str) or not VERSION.fullmatch(item['version'])
                or item.get('arch') != ('amd64' if kind == 'deb' else 'x86_64')
                or not isinstance(item.get('sha256'), str)
                or not re.fullmatch('[0-9a-f]{64}', item['sha256'])
                or type(item.get('size')) is not int or not 0 < item['size'] <= MAX_PACKAGE):
            raise ValueError('Invalid installer package manifest.')
        if archive.getinfo(item['file']).file_size != item['size']:
            raise ValueError('Package size mismatch.')
    expected = {'__main__.py', 'manifest.json', *[item['file'] for item in packages]}
    if len(archive.infolist()) != len(expected) or set(archive.namelist()) != expected:
        raise ValueError('Unexpected archive entry.')
    return manifest


def unpack(archive, manifest, directory):
    paths = []
    for item in manifest['packages']:
        path = directory / item['file']
        # Never extract paths, links, modes or scripts supplied by an archive.
        with archive.open(item['file']) as source, path.open('xb') as output:
            shutil.copyfileobj(source, output)
        if digest(path) != item['sha256']:
            raise ValueError('Bundled package checksum mismatch.')
        actual = metadata(path, manifest['format'])
        if actual != {key: item[key] for key in ('name', 'version', 'arch')}:
            raise ValueError('Bundled package metadata mismatch.')
        if manifest['format'] == 'rpm' and item['name'] != 'rs-termix':
            signature(path)
        paths.append(path)
    return paths


def installed(item, kind):
    """Preserve an equal/newer installed native package using native EVR rules."""
    if kind == 'deb':
        result = run(['/usr/bin/dpkg-query', '-W', '-f=${db:Status-Status}\n${Version}\n', item['name'] + ':amd64'], check=False)
        fields = result.stdout.splitlines()
        if result.returncode == 1:
            return False
        result.check_returncode()
        if not fields or fields[0] != 'installed':
            return False
        if len(fields) != 2 or not VERSION.fullmatch(fields[1]):
            raise ValueError('Invalid installed package version.')
        compare = run(['/usr/bin/dpkg', '--compare-versions', fields[1], 'ge', item['version']], check=False)
        if compare.returncode not in (0, 1):
            compare.check_returncode()
        return compare.returncode == 0
    result = run(['/usr/bin/rpm', '-q', '--queryformat', '%{EPOCHNUM}:%{VERSION}-%{RELEASE}\n', item['name'] + '.x86_64'], check=False)
    if result.returncode == 1:
        return False
    result.check_returncode()
    version = result.stdout.strip()
    if not VERSION.fullmatch(version):
        raise ValueError('Invalid installed RPM version.')
    # Fedora 41+ uses RPM >=4.16, whose vercmp compares full EVR strings.
    # The strict version alphabet excludes quotes, braces and Lua metacharacters.
    expression = "%{lua:print(rpm.vercmp('" + version + "','" + item['version'] + "'))}"
    comparison = run(['/usr/bin/rpm', '--eval', expression]).stdout.strip()
    if comparison not in ('-1', '0', '1'):
        raise ValueError('RPM version comparison failed.')
    return comparison != '-1'


def install_command(paths, kind, simulate):
    if kind == 'deb':
        command = ['/usr/bin/apt-get', *AUTH, '--no-remove', '-o', 'APT::Get::allow-downgrades=false',
                   '-o', 'APT::Install-Recommends=true',
                   '-s' if simulate else '-y', 'install', *map(str, paths)]
    else:
        command = ['/usr/bin/dnf5', '--setopt=protected_packages=*', '--setopt=obsoletes=False',
                   '--setopt=install_weak_deps=True',
                   'install', '--no-allow-downgrade', '--assumeno' if simulate else '-y', *map(str, paths)]
    return command if simulate else ['/usr/bin/pkexec', *command]


def install(archive_path, *, simulate=False, info=False):
    with zipfile.ZipFile(archive_path) as archive:
        manifest = read_manifest(archive)
        if info:
            print(json.dumps(manifest, indent=2, sort_keys=True))
            return
        target = host()
        if any(manifest.get(key) != value for key, value in target.items()):
            raise ValueError('Installer requires its exact build distro, VERSION_ID and x86_64 architecture.')
        if not simulate and os.geteuid() == 0:
            raise ValueError('Run setup as your desktop user; only the package manager is elevated.')
        with tempfile.TemporaryDirectory(prefix='rs-termix-vpn-', dir='/tmp') as temporary:
            directory = Path(temporary)  # mkdtemp creates a private 0700 directory.
            paths = unpack(archive, manifest, directory)
            paths = [path for path, item in zip(paths, manifest['packages']) if not installed(item, manifest['format'])]
            if not paths:
                print('The bundled packages or newer versions are already installed.')
                return
            command = install_command(paths, manifest['format'], simulate)
            print('Installing native packages in one transaction; repositories supply other dependencies.', flush=True)
            # Inherit terminal streams for package-manager progress and errors;
            # discard caller-controlled environment/config search paths.
            result = subprocess.run(command, env=ENV, cwd='/', check=False)
            if simulate and manifest['format'] == 'rpm' and result.returncode == 1:
                # DNF's --assumeno exits 1 both on cancellation and errors. Do
                # not claim this proved dependency resolution succeeded.
                raise RuntimeError('DNF preview ended without installation; inspect its transaction/errors above (exit 1).')
            result.check_returncode()


def from_binary(binary, output):
    # Build only the local package format. There is no cross-distro dependency
    # on rpmbuild for a Debian builder or dpkg-deb for a Fedora builder.
    import tomllib
    from package import ROOT, linux_packages

    version = tomllib.loads((ROOT / 'crates/runtime/Cargo.toml').read_text())['package']['version']
    if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', version):
        raise ValueError('Expected a numeric runtime version')
    kind = host()['format']
    with tempfile.TemporaryDirectory(prefix='rs-termix-native-', dir='/tmp') as stage:
        directory = Path(stage)
        linux_packages(binary.resolve(strict=True), version, directory / 'build', directory, kind=kind)
        native, = directory.glob('*.' + kind)
        return build(native, output)


def main():
    if zipfile.is_zipfile(sys.argv[0]):
        parser = argparse.ArgumentParser(description='Install rs-termix with OpenConnect and OpenVPN using one native package transaction.')
        mode = parser.add_mutually_exclusive_group()
        mode.add_argument('--info', action='store_true')
        mode.add_argument('--simulate', action='store_true')
        args = parser.parse_args()
        install(Path(sys.argv[0]).resolve(strict=True), simulate=args.simulate, info=args.info)
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        source = parser.add_mutually_exclusive_group(required=True)
        source.add_argument('--package', type=Path)
        source.add_argument('--binary', type=Path)
        parser.add_argument('--output', type=Path, required=True)
        args = parser.parse_args()
        if args.binary:
            from_binary(args.binary, args.output)
        else:
            build(args.package, args.output)
        print(args.output)


if __name__ == '__main__':
    try:
        main()
    except (ValueError, OSError, RuntimeError, subprocess.SubprocessError, zipfile.BadZipFile, KeyError) as error:
        sys.exit(str(error))
