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

Upstream build recipe and source availability:
https://gitlab.com/openconnect/openconnect/-/tree/8b702bf2dbaf11302ed98629214b1df5d50a12aa
https://gitlab.com/openconnect/build-images
https://www.wintun.net/

Native verification (disposable Windows x64 VM only): build the release executable,
then run python packaging/vpn_windows.py --binary target/release/rs-termix.exe
--output dist/rs-termix-test.exe --version 0.1.0 . Build checks exact upstream bytes
and the Wintun Authenticode trust chain; it never launches the upstream installer.
Inspect the Inno setup, then run it elevated in the VM. Check sc.exe qc rs-termix-vpn
(LocalSystem, DEMAND_START, quoted fixed path with --vpn-service), and sc.exe sdshow
rs-termix-vpn (IU only LCRP). As a standard interactive user, query/start must work;
stop/config/delete must fail. Verify adapter creation/cleanup through a synthetic
VPN fixture, then upgrade/reinstall and uninstall. Confirm the service disappears,
other VPNs/drivers survive, and a conflicting service name or writable/reparse
installation directory is refused. These native checks have not run on Linux.
