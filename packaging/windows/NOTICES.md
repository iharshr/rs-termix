rs-termix Windows VPN INTERNAL TEST BUILD — REDISTRIBUTION REVIEW PENDING

This unpublished test installer includes upstream OpenConnect 9.21 CLI from the
OpenConnect project's persistent tagged GitLab CI job 14877945032, commit
8b702bf2dbaf11302ed98629214b1df5d50a12aa. The official distribution link is
https://www.infradead.org/openconnect/packages.html#windows . The executable,
routing script and runtime libraries are unmodified and pinned in dependencies.json.
OpenConnect is LGPL-2.1; COPYING.LGPL and its exact upstream source archive are
included in the notices and companion -sources.tar.gz respectively. Users may
replace the dynamically linked LGPL components; rs-termix does not prevent this.

Wintun 0.14.1 is byte-identical to the amd64 DLL from
https://www.wintun.net/builds/wintun-0.14.1.zip . Its official license and README
are included. Windows Authenticode signature validation is required during build.
The upstream signed DLL embeds its driver and installs it when an elevated
service creates an adapter; users do not install a separate driver manually.

The bundle also contains GnuTLS, nettle/hogweed, GMP, libtasn1, libstoken,
libxml2, liblz4, gettext/libintl, iconv, zlib and GCC/MinGW runtime DLLs, and
vpnc-script-win.js. Exact transitive dependency source archives and notices have
NOT yet been collected/verified. The upstream NSIS artifact does not include
these. The companion source archive is therefore INCOMPLETE. Do not publish or
redistribute this installer until those obligations have been reviewed and met.
The redistribution-pending.json file records this build's SHA256 and pending state.
No public release is authorized by this build script.

OpenVPN (the release pinned in dependencies.json) is a separate program that
rs-termix starts; none of its code is linked into rs-termix. It is GPL-2.0 with
an OpenSSL linking exception. Its files are taken unmodified from the official
amd64 MSI by an administrative (unpack only) extraction. COPYING and the other
licence texts are copied from the exact source archive into the notices, and the
archive itself is in the companion -sources.tar.gz. The ovpn-dco and
tap-windows6 drivers are signed upstream packages with their own licences,
copied the same way from their pinned sources. The setup adds them with pnputil
and removes only the copies it added.

Sources and notices for the libraries shipped with OpenVPN (OpenSSL, LZ4, LZO,
pkcs11-helper, the Microsoft runtime and any other listed DLL) have NOT been
collected or verified either.

Upstream build recipe and source availability:
https://gitlab.com/openconnect/openconnect/-/tree/8b702bf2dbaf11302ed98629214b1df5d50a12aa
https://gitlab.com/openconnect/build-images
https://www.wintun.net/
https://github.com/OpenVPN/openvpn
https://github.com/OpenVPN/ovpn-dco-win
https://github.com/OpenVPN/tap-windows6

Native verification (disposable Windows x64 VM only): build the release executable,
then run python packaging/vpn_windows.py --binary target/release/rs-termix.exe
--output dist/rs-termix-test.exe --version 0.1.0 . Build checks exact upstream bytes
and the driver Authenticode trust chains; it never launches the upstream installers.
The build stops until every placeholder in dependencies.json has a verified value.
Inspect the Inno setup, then run it elevated in the VM. Check sc.exe qc rs-termix-vpn
(LocalSystem, DEMAND_START, quoted fixed path with --vpn-service), and sc.exe sdshow
rs-termix-vpn (IU only LCRP). As a standard interactive user, query/start must work;
stop/config/delete must fail. Verify adapter creation/cleanup through a synthetic
VPN fixture, then upgrade/reinstall and uninstall. Confirm the service disappears,
other VPNs/drivers survive, and a conflicting service name or writable/reparse
installation directory is refused. These native checks have not run on Linux.
