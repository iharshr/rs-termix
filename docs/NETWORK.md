# Network profiles · M3.6a, M7.3a and M7.3d

## Implementation plan

1. **Saved definitions.** Keep named tunnel and VPN definitions in SQLite. Include them in encrypted workspace sync. Validate every field at save and start. Bind a tunnel to both its saved host ID and the reviewed username, address and SSH port. Require a fresh edit after a destination changes.
2. **Tunnel supervisor.** Give one runtime ownership of each child and listening port it requests. Launch the system OpenSSH client without a shell. Confirm the direction, listening machine and destination before each start. Handle startup conflicts, failed authentication, stop during connection and runtime exit.
3. **OpenConnect supervisor.** Use OpenConnect for password login or delegate interactive sign-in to the OS. Give NetworkManager control of the VPN interface, routes, DNS and teardown. Generate a fresh temporary connection ID for every launch.
4. **Both workspaces.** Provide the same Network actions in Slint and the embedded browser. Keep the server on loopback, with separate opt-ins for SSH and VPN activation. Show transitional states, errors, refresh and stop. Saving alone, startup, import and sync never start a connection.
5. **Verification.** Use throwaway keys, an isolated SSH server, a local echo service, a simulated NetworkManager and synthetic UI records. A real VPN trial needs a dedicated test device, gateway and approval to change its routes.
6. **Follow-up.** Test Linux desktop agents, DNS and route restoration on a real VPN. Design signed, least-privilege macOS and Windows adapters with per-session consent, revocation and crash recovery. Keep the server offline from mobile clients until the authenticated remote gateway is ready.

## Using Network

Open **Network → New profile**. Desktop opens directly. Browser users run `rs-termix serve --enable-terminal` for SSH and can add `--enable-vpn` for Linux VPN activation. Both switches are optional. Without them, the corresponding profiles can still be saved and edited. The authenticated browser controls connections on the machine running the server. Closing a tab leaves those connections running. Use **Stop** or exit the runtime normally.

| Type | Requested listener | Where the destination is reached | Example |
| --- | --- | --- | --- |
| Local | Runtime at 127.0.0.1 | From the saved SSH host | Local port 15432 to db.internal port 5432 |
| Remote | SSH server at 127.0.0.1 | From the runtime | Server port 18080 to runtime 127.0.0.1 port 8080 |
| Dynamic | Runtime at 127.0.0.1 | The SSH host opens destinations requested by a SOCKS client | Set the client to SOCKS5 on local port 1080 |
| OpenConnect | OS VPN interface | Determined by VPN policy | Gateway vpn.example.org/group with the appropriate VPN protocol |

### SSH requirements

Connect through a trusted SSH host with forwarding allowed. Verify its fingerprint independently first and configure an agent or a key that works without a prompt. The same launch-time `--identity-file` and `--known-hosts` options apply to terminals and tunnels. A tunnel runs an independent [OpenSSH forwarding process](https://man.openbsd.org/ssh), with no login shell, no agent forwarding and strict host-key checks. A running listener does not guarantee that the destination service is reachable or that each forwarded connection will be allowed.

Review every remote forward with the server administrator. The server's [GatewayPorts policy](https://man.openbsd.org/sshd_config#GatewayPorts) can force an externally reachable listener even when the client asks for loopback. Other local users on a shared machine may also reach a loopback port. Avoid forwarding sensitive services, including this preview's HTTP endpoint.

### Connect a system VPN on Linux

[Desktop sign-in](images/vpn-desktop.png) · [Browser sign-in](images/vpn-web.png)

Use a Linux desktop with NetworkManager, nmcli, OpenConnect and the NetworkManager OpenConnect plugin. For the web app, start `rs-termix serve --enable-vpn`. A browser session controls the VPN on the computer running that command. Windows and macOS can manage profiles only.

1. Choose **Network → + VPN**. Enter the server address your administrator supplied. For [GlobalProtect](https://www.infradead.org/openconnect/globalprotect.html), use the portal hostname when available. An IP address can trigger a certificate name mismatch. Leave **GlobalProtect (gp)** selected unless your provider uses a different protocol.
2. Enter your **VPN** username and password. Choose **Save & connect**. A profile name is optional and defaults to the server address. **Save profile** alone discards the password and leaves the VPN stopped.
3. OpenConnect handles the portal and a single advertised gateway. If either server's certificate cannot be verified, check its hostname and the entire displayed fingerprint through a trusted channel with your administrator. **Trust once** applies to this login. Cancel if you cannot confirm the fingerprint. Fixing the certificate or using a matching hostname avoids repeated warnings.
4. Approve the system permission dialog if one appears. Never enter your sudo password in a VPN field. Once the status is **running**, NetworkManager applies the VPN's routing and DNS policy for applications on the machine. A split tunnel may route only specified destinations.
5. Choose **Disconnect** to end the session. To reconnect, select the saved VPN and enter the password again.

**OS sign-in** uses your desktop's VPN agent. Try this option for single sign-on, MFA or multiple gateways. Support depends on the installed plugin and agent. If cleanup fails, check the OS network panel for the temporary rs-termix connection.

### What stays on the device

The password travels over a private pipe to [OpenConnect's authentication phase](https://manpages.debian.org/testing/openconnect/openconnect.8.en.html). The runtime reads the final gateway, certificate fingerprint, optional DNS override and session cookie without evaluating a shell script. It passes these to the [OpenConnect plugin](https://github.com/GNOME/NetworkManager-openconnect/blob/1.2.10/src/nm-openconnect-service.c) through a dedicated system bus connection. The app never puts the password or session cookie in command arguments, environment variables, logs, profile records or sync payloads.

The password path requests a [volatile NetworkManager connection](https://networkmanager.pages.freedesktop.org/NetworkManager/NetworkManager/gdbus-org.freedesktop.NetworkManager.html#org-freedesktop-NetworkManager.AddAndActivateConnection2) restricted to the local account, with autoconnect off and activation bound to that D-Bus client. The worker checks activation before reporting **running**. Disconnect targets the returned active connection path. OS sign-in uses its own temporary profile and generated UUID.

## Ownership

The core owns validation, stale-write rejection and storage. The runtime serializes actions across the desktop or local API, records the reviewed snapshot and tracks workers independently from terminal tabs. A running tunnel retains its original endpoint if a different process edits the catalog. Stop it in the runtime that launched it. Manage a database from one runtime at a time. Avoid concurrent desktop and browser controllers on the same device.

[Workspace sync](GITHUB-SYNC.md) includes network definitions. The legacy CLI profile sync excludes them. No network control is exposed to AI, MCP or sync. The source repository contains no operational connection definitions.
