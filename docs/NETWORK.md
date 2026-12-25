# Network profiles · M3.6a, M7.3a, M7.3c, M7.3d and M7.3e

## Implementation plan

1. **Saved definitions.** Keep named tunnel and VPN definitions in SQLite. Include them in encrypted workspace sync. Validate every field at save and start. Bind a tunnel to both its saved host ID and the reviewed username, address and SSH port. Require a fresh edit after a destination changes.
2. **Tunnel supervisor.** Give one runtime ownership of each forward and listening port it requests. Use the built-in SSH engine, or system OpenSSH without a shell for hosts set to it. Confirm the direction, listening machine and destination before each start. Handle startup conflicts, failed authentication, stop during connection, lost connections and runtime exit.
3. **OpenConnect supervisor.** Use OpenConnect for password login or delegate interactive sign-in to the OS. Use NetworkManager on Linux and an OS-authorized helper for a single tunnel on Windows or macOS.
4. **Both workspaces.** Provide the same Network actions in Slint and the embedded browser. Keep the server on loopback, with separate opt-ins for SSH and VPN activation. Show transitional states, errors, refresh and stop. Saving alone, startup, import and sync never start a connection.
5. **Verification.** Use throwaway keys, an isolated SSH server, a local echo service, a simulated NetworkManager and synthetic UI records. A real VPN trial needs a dedicated test device, gateway and approval to change its routes.
6. **Follow-up.** Test Linux desktop agents, DNS and route restoration on a real VPN. Sign the macOS and Windows helpers and qualify elevation, route restoration and crash recovery on live systems. Keep the server offline from mobile clients until the authenticated remote gateway is ready.

## Using Network

Open **Network → New profile**. Desktop opens directly. Browser users run `rs-termix serve --enable-terminal` for SSH and can add `--enable-vpn` for system VPN activation. Both switches are optional. Without them, the corresponding profiles can still be saved and edited. The authenticated browser controls connections on the machine running the server. Closing a tab leaves those connections running. Use **Stop** or exit the runtime normally.

| Type | Requested listener | Where the destination is reached | Example |
| --- | --- | --- | --- |
| Local | Runtime at 127.0.0.1 | From the saved SSH host | Local port 15432 to db.internal port 5432 |
| Remote | SSH server at 127.0.0.1 | From the runtime | Server port 18080 to runtime 127.0.0.1 port 8080 |
| Dynamic | Runtime at 127.0.0.1 | The SSH host opens destinations requested by a SOCKS client | Set the client to SOCKS5 on local port 1080 |
| OpenConnect | OS VPN interface | Determined by VPN policy | Gateway vpn.example.org/group with the appropriate VPN protocol |

### SSH requirements

The SSH host must allow forwarding. A tunnel uses the host's [engine](../README.md#connect-to-a-server), and the launch-time `--identity-file` and `--known-hosts` options apply to it as to terminals.

**Built-in engine (default).** Starting a tunnel can ask you to accept a new host key, enter a password or passphrase, or answer a server question. It shares a signed-in connection with your terminals. A lost connection is retried after 1, 2, 4, 8, 15 and then every 30 seconds, with some random variation, until you stop the tunnel. Local listeners stay open meanwhile and close each new connection at once. Retries never ask: a tunnel that needs a password or code shows that it needs sign-in, and a changed key or rejected sign-in stops it. A first start that fails is not retried. The list also shows connection and byte counts. One tunnel carries up to 256 connections at a time. The dynamic proxy is SOCKS5 without authentication, CONNECT only, and the SSH server resolves names.

**System OpenSSH.** Verify the fingerprint independently first and configure an agent or a key that works without a prompt. The tunnel runs an independent [OpenSSH forwarding process](https://man.openbsd.org/ssh) with no login shell, no agent forwarding and strict host-key checks. It is not reconnected automatically.

A running listener does not guarantee that the destination service is reachable or that each forwarded connection will be allowed. A forward that fails shows a warning while the tunnel keeps running.

Review every remote forward with the server administrator. The server's [GatewayPorts policy](https://man.openbsd.org/sshd_config#GatewayPorts) can force an externally reachable listener even when the client asks for loopback. Other local users on a shared machine may also reach a loopback port. Avoid forwarding sensitive services, including this preview's HTTP endpoint.

### Connect a system VPN

[Desktop sign-in](images/vpn-desktop.png) · [Browser sign-in](images/vpn-web.png)

Use a local desktop session. The [VPN installer preview](../packaging/README.md#vpn-setup-preview) is available in the source tree. It has not been released. Approve the installer through the operating system, then launch the installed app as a normal user. Never put an administrator password into a VPN profile.

| Desktop | What setup provides | Where the saved login lives |
| --- | --- | --- |
| Windows x64 | Setup installs the CLI, the routing script, [Wintun](https://www.wintun.net/) and a demand-start Windows service. Launch rs-termix from Start. | Windows Credential Manager, local to this user and machine |
| Mac, Intel or Apple Silicon | The matching package installs an app with the CLI, its libraries, the routing script and a system helper. Launch rs-termix from Applications. | macOS Keychain |
| Ubuntu, Debian or Fedora x64 | The distro-matched setup includes the app, CLI and NetworkManager plugin. The package manager installs the rest in the same transaction. The regular .deb and .rpm can obtain these components from the distro as dependencies. | Desktop Secret Service |

**Later connections.** Windows and macOS start their installed helpers automatically. The app stores no administrator credentials. Linux keeps the desktop's NetworkManager policy. A managed computer may require additional authentication. Updates, repairs and removal can require another administrator approval. A keyring unlock, a changed certificate or a VPN challenge may still need your attention.

**Browser.** Start the installed executable with `serve --enable-vpn`. The VPN affects the computer running rs-termix. The web page cannot install a helper or change OS permissions.

**Check setup.** With the VPN disconnected, run the installed executable with `--check-vpn`. It checks that OpenConnect starts. On an installed Windows or Mac build it also checks the local helper. It does not contact a gateway or modify routes. If setup fails, use the installed app in a local desktop session and repair the installation if necessary.

**Portable downloads.** The raw binaries and archives keep their existing behavior. They require an administrator-installed [OpenConnect CLI](https://www.infradead.org/openconnect/building.html) and can prompt for permission per connection. Windows looks for `openconnect.exe` and [`vpnc-script-win.js`](https://www.infradead.org/openconnect/vpnc-script.html) together under Program Files in OpenConnect or OpenConnect-GUI, plus a supported driver. Portable macOS builds use the root-owned [MacPorts installation](https://ports.macports.org/port/openconnect/) from `sudo port install openconnect vpnc-scripts`. Linux needs NetworkManager, OpenConnect, its NetworkManager plugin and secret-tool for saved passwords.

1. Choose **Network → + VPN**. Enter the server address your administrator supplied. For [GlobalProtect](https://www.infradead.org/openconnect/globalprotect.html), use the portal hostname when available. An IP address can trigger a certificate name mismatch. Leave **GlobalProtect (gp)** selected unless your provider uses a different protocol.
2. Enter your **VPN** username and password. To reconnect with one click later, select **Remember password** and choose **Save & connect**. A profile name is optional and defaults to the server address. **Save profile** alone discards the password and leaves the VPN stopped.
3. OpenConnect handles the portal and a single advertised gateway. If you see a certificate warning, check the server, port and entire fingerprint with your administrator through a trusted channel. Choose **Trust & remember** to save that decision on this device or **Trust once** for this login. The gateway may have a separate certificate. Cancel if you cannot confirm a fingerprint.
4. Approve the system permission dialog if one appears. Only enter VPN credentials in the app. Your operating system handles administrator credentials. The VPN's routes and DNS can affect other applications on the computer. A split tunnel may route only specified destinations.
5. Choose **Disconnect** to end the session. Next time, choose **Connect** on the saved profile. You may need to unlock your desktop keyring. If you left **Remember password** unchecked, enter your password for each connection.

### Change or forget a login

- **Changed certificate.** Stop and verify the new fingerprint with your administrator. **Replace trust** updates the saved fingerprint after a successful connection. **Trust once** preserves the previous fingerprint. An unchanged public key can survive a routine certificate renewal when OpenConnect supplies a public-key fingerprint.
- **Changed password.** Open the profile editor, enter the new password, select **Remember password** and connect again. A failed sign-in leaves the previous login intact. Leaving the option off uses the new password once.
- **Forget login.** Disconnect, choose **Forget login** and confirm. This clears the password and trusted fingerprints on this device, keeping the VPN profile. Do this before changing the gateway, protocol or username. Removing the profile here also clears its login.
- **Missing or locked keyring.** Check Windows Credential Manager or unlock your macOS login keychain. On Linux, install [secret-tool](https://manpages.debian.org/testing/libsecret-tools/secret-tool.1.en.html) and enable a [Secret Service](https://specifications.freedesktop.org/secret-service-spec/latest/) provider in your desktop session. If you deleted the OS entry separately, choose **Forget login** to clear the stale reference. A connection can succeed even if saving fails. Look for the saved login indicator after disconnecting.

**OS sign-in** is available on Linux through the desktop VPN agent. Try this option for single sign-on, MFA or multiple gateways. Support depends on the installed plugin and agent. On Windows and macOS, use your provider's client if your VPN requires browser sign-in, MFA or manual gateway selection. If cleanup fails, check the OS network panel for the temporary rs-termix connection.

### What stays on the device

Password and certificate storage are separate opt-ins. A new keyring entry is written only after the runtime confirms activation. Both clients use the runtime machine's keyring. Reconnect sends a profile ID and revision to that runtime. It never sends the saved password back to the browser.

The OS entry is scoped to the database path, a random device marker, the profile and the exact server address, protocol and username. SQLite stores a local reference, a password-present flag and a count of trusted servers. Neither the login nor that reference is included in GitHub sync. If sync replaces or removes a profile, its saved login is detached immediately. The runtime retries cleanup of detached keyring entries on subsequent explicit VPN keyring use. To clear credentials immediately, forget the login on that device before removing the profile elsewhere or moving the database.

Connections without saved trust use OpenConnect's normal certificate checks. For remembered exceptions, rs-termix checks the full SHA-256 fingerprint by server and port for each challenged peer, including redirects. The [OpenConnect client](https://manpages.debian.org/testing/openconnect/openconnect.8.en.html) supplies the fingerprint. A new peer or changed key needs review. The app never installs a system-wide trust exception. If the client does not report a usable port, only **Trust once** is available.

The password travels over a private pipe to [OpenConnect's authentication phase](https://manpages.debian.org/testing/openconnect/openconnect.8.en.html). The runtime reads the final gateway, certificate fingerprint, optional DNS override and session cookie without evaluating a shell script. On Linux it passes these to the [OpenConnect plugin](https://github.com/GNOME/NetworkManager-openconnect/blob/1.2.10/src/nm-openconnect-service.c) through a dedicated system bus connection. The app never puts the password or session cookie in command arguments, environment variables, logs, profile records or sync payloads.

On Windows and macOS a privileged helper receives the final session through a private named pipe or Unix socket. The helper checks the protocol, destination, optional DNS override and fingerprint, launches the installed OpenConnect client with certificate pinning and sends the cookie through stdin. The password stays in the user session. The helper reports success when the client reports configuration and its assigned address is available locally. This does not prove every route or DNS policy is correct. Disconnect requests a graceful stop. Losing the parent channel also stops the tunnel. If cleanup is unconfirmed, check routes, DNS and your VPN interface in the OS network panel. The [upstream Windows script](https://www.infradead.org/openconnect/vpnc-script.html) may leave addresses on the adapter.

On Linux, the password path requests a [volatile NetworkManager connection](https://networkmanager.pages.freedesktop.org/NetworkManager/NetworkManager/gdbus-org.freedesktop.NetworkManager.html#org-freedesktop-NetworkManager.AddAndActivateConnection2) restricted to the local account, with autoconnect off and activation bound to that D-Bus client. The worker checks activation before reporting **running**. Disconnect targets the returned active connection path. OS sign-in uses its own temporary profile and generated UUID.

## Ownership

The core owns validation, stale-write rejection and storage. The runtime serializes actions across the desktop or local API, records the reviewed snapshot and tracks workers independently from terminal tabs. A running tunnel retains its original endpoint if a different process edits the catalog. Stop it in the runtime that launched it. Manage a database from one runtime at a time. Avoid concurrent desktop and browser controllers on the same device.

[Workspace sync](GITHUB-SYNC.md) includes network definitions. The legacy CLI profile sync excludes them. No network control is exposed to AI, MCP or sync. The source repository contains no operational connection definitions.
