# Network profiles · M3.6a and M7.3a

## Implementation plan

1. **Saved definitions.** Keep named tunnel and VPN definitions in SQLite. Include them in encrypted workspace sync. Validate every field at save and start. Bind a tunnel to both its saved host ID and the reviewed username, address and SSH port. Require a fresh edit after a destination changes.
2. **Tunnel supervisor.** Give one runtime ownership of each child and listening port it requests. Launch the system OpenSSH client without a shell. Confirm the direction, listening machine and destination before each start. Handle startup conflicts, failed authentication, stop during connection and runtime exit.
3. **OpenConnect supervisor.** Delegate Linux VPN acquisition, routes, DNS, sign-in and teardown to NetworkManager. Use a fresh temporary connection ID for each launch. Keep elevated privileges, certificates, passwords and MFA outside rs-termix.
4. **Both workspaces.** Provide the same Network actions in Slint and the embedded browser. Keep the server on loopback, with separate opt-ins for SSH and VPN activation. Show transitional states, errors, refresh and stop. Never connect on save, startup, import or sync.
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

### OpenConnect requirements

Use a Linux desktop with NetworkManager, nmcli, its OpenConnect VPN plugin and a compatible desktop authentication agent. Save just the gateway, [protocol](https://www.infradead.org/openconnect/manual.html) and optional username hint. Use your OS prompts for credentials and certificate decisions. Protocol, group and authentication support depend on the installed plugin and the gateway. VPN activation may change system routes, DNS and connectivity for other applications.

The adapter uses a temporary non-autoconnect [NetworkManager connection](https://networkmanager.pages.freedesktop.org/NetworkManager/NetworkManager/nmcli.html). Stop removes only the connection created by this launch. If the runtime is forcibly killed or NetworkManager refuses cleanup, check the OS network panel for a remaining rs-termix connection. Other platforms can manage definitions without activating a VPN.

## Ownership

The core owns validation, stale-write rejection and storage. The runtime serializes actions across the desktop or local API, records the reviewed snapshot and tracks workers independently from terminal tabs. A running tunnel retains its original endpoint if a different process edits the catalog. Stop it in the runtime that launched it. Manage a database from one runtime at a time. Avoid concurrent desktop and browser controllers on the same device.

[Workspace sync](GITHUB-SYNC.md) includes network definitions. The legacy CLI profile sync excludes them. No network control is exposed to AI, MCP or sync. The source repository contains no operational connection definitions.
