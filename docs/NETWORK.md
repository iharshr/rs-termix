# Tunnels and VPNs · M3.6a, M7.3a to M7.3e

## What Network does

- **Tunnels** are SSH port forwards through a saved host. Each has its own switch.
- **VPNs** use OpenVPN or the OpenConnect family. Each has its own switch. One VPN runs at a time.
- Definitions live in SQLite and are part of encrypted workspace sync. Passwords, keys, certificates and saved trust stay on the device.
- Saving, import and sync never start a connection. The only automatic start is one VPN that you mark **Connect when rs-termix starts**.
- A tunnel or VPN belongs to the running rs-termix process. It stops when that process exits.

This guide describes version 0.4.0. v0.3.1 and earlier releases do not have the VPN screens described here.

## Using Network

Open **Network**. The **VPN** list comes first, then **Tunnels**. The buttons are **Add VPN**, **Import .ovpn** and **Add tunnel**. Desktop needs no flag. Browser users run `rs-termix serve --enable-terminal` for SSH tunnels and add `--enable-vpn` for VPNs. Without a flag the profiles can still be saved and edited. The browser controls connections on the machine that runs the server, and closing the tab leaves them running.

| Type | Requested listener | Where the destination is reached | Example |
| --- | --- | --- | --- |
| Local | Runtime at 127.0.0.1 | From the saved SSH host | Local port 15432 to db.internal port 5432 |
| Remote | SSH server at 127.0.0.1 | From the runtime | Server port 18080 to runtime 127.0.0.1 port 8080 |
| Dynamic | Runtime at 127.0.0.1 | The SSH host opens destinations requested by a SOCKS client | Set the client to SOCKS5 on local port 1080 |

A tunnel asks you to review it the first time it starts, and again after its destination changes.

### SSH requirements

The SSH host must allow forwarding. A tunnel uses the host's [engine](../README.md#connect-to-a-server), and the launch-time `--identity-file` and `--known-hosts` options apply to it as to terminals.

**Built-in engine (default).** Starting a tunnel can ask you to accept a new host key, enter a password or passphrase, or answer a server question. It shares a signed-in connection with your terminals. A lost connection is retried after 1, 2, 4, 8, 15 and then every 30 seconds, with some random variation, until you stop the tunnel. Local listeners stay open meanwhile and close each new connection at once. Retries never ask: a tunnel that needs a password or code shows that it needs sign-in, and a changed key or rejected sign-in stops it. A first start that fails is not retried. The list also shows connection and byte counts. One tunnel carries up to 256 connections at a time. The dynamic proxy is SOCKS5 without authentication, CONNECT only, and the SSH server resolves names.

**System OpenSSH.** Verify the fingerprint independently first and configure an agent or a key that works without a prompt. The tunnel runs an independent [OpenSSH forwarding process](https://man.openbsd.org/ssh) with no login shell, no agent forwarding and strict host-key checks. It is not reconnected automatically.

A running listener does not guarantee that the destination service is reachable or that each forwarded connection will be allowed. A forward that fails shows a warning while the tunnel keeps running.

Review every remote forward with the server administrator. The server's [GatewayPorts policy](https://man.openbsd.org/sshd_config#GatewayPorts) can force an externally reachable listener even when the client asks for loopback. Other local users on a shared machine may also reach a loopback port. Avoid forwarding sensitive services, including this preview's HTTP endpoint.

## Connect a system VPN

A VPN changes routes and DNS for the whole computer, so other programs are affected too.

### Add a VPN

1. Choose **Add VPN**.
2. Enter the **Server**, choose the **Type**, and enter your **Username** and **Password**. The username may stay empty. The server then asks for it. No type is preselected. It is usually the name of the app your provider tells you to install.
3. Tick **Remember on this device** if you want to connect again without typing.
4. Choose **Save & Connect**.

Add a client certificate if your provider gave you one: a PEM file with certificate and key, two PEM files, or a PKCS#12 file. **Advanced** holds the name, the group or gateway, the reported system, reconnect and connect on start. Errors stay beside the form and typed values stay.

### Import .ovpn

Choose **Import .ovpn**, or drop one `.ovpn` or `.conf` file and its certificate files on the page. Before anything is saved, a review shows:

- the name, the servers and how you sign in;
- files that the profile needs and that are missing;
- problems that stop saving, and warnings such as a profile that does not check the server's certificate;
- unknown settings, which you can leave out with **Save without these settings**;
- refused settings (programs, plugins, proxies) and ignored ones;
- the routing choice: send all traffic through this VPN, or only the VPN's own networks;
- username, password, key passphrase and **Remember on this device**.

Then choose **Save** or **Save & Connect**. On Linux, "all traffic" is preselected. If websites stop loading while connected, choose "Only the VPN's own networks". TAP and static-key profiles are not supported.

### The switch and what the row says

One switch per VPN turns it on and off. A click while it is busy cancels. The row's **More** menu has **Edit**, **Connect on launch**, **Reconnect automatically**, **Forget sign-in…** and **Remove…**. Disconnect before you edit or remove.

| Row text | Meaning |
| --- | --- |
| Not connected | The VPN is off |
| Finding the server… | The server name is being resolved |
| Signing in… / Waiting for your answer | Sign-in is running, or a question is open |
| Waiting for approval from your system… | The operating system is asking for permission |
| Setting up the connection… | The tunnel, routes and DNS are being set up. OpenVPN on Linux shows this for the whole connect |
| Connected | Followed by address, time, traffic and, on Linux, what is routed: "All traffic", "All IPv4 traffic" or "Only the VPN's networks" |
| No answer from the VPN server. Waiting… | The client is still trying by itself |
| Connection lost. Trying again in … (attempt …) | rs-termix is reconnecting |
| Disconnecting… | The tunnel is being removed |
| Any other message | The connection failed or needs you. The row button says what to do: **Try again**, **Sign in**, **Check certificate**, **Edit**, **Add file**, **Setup help** or **Review** |

The route line on a connected row is read from the system's route tables. It can lag by a few seconds, and it does not recognise routes narrower than /4 or policy routing.

**Questions.** A server certificate that the system does not trust is shown with its fingerprint. Check it with your administrator. Trust it once, trust and remember it, or cancel. A changed saved certificate gets a warning, and Cancel has the focus. Groups, gateways, one-time codes and other server questions are asked in the same dialog. One-time codes are never stored.

**Status chip.** When you have a VPN profile, a chip is always visible: "VPN off", "Connecting…", the VPN's name, "Reconnecting…", "Disconnecting…" or "VPN: sign in". A click opens Network.

**One VPN at a time.** Turning on a second VPN offers **Switch to NAME**. The first one is disconnected before the second starts.

**Review after sync.** A profile that arrived or changed through sync asks for one review before it connects. A rename does not.

### Remember on this device

The password, key passphrase and trusted certificate fingerprints are kept in the operating system's keyring: Secret Service through `secret-tool` on Linux, Credential Manager on Windows, Keychain on macOS. They are saved after a successful sign-in. **Forget sign-in** in the row menu removes them. A password that the server refused is not sent again until a sign-in succeeds.

### Reconnect and connect on start

**Reconnect automatically** is on by default. After a lost connection rs-termix waits 1, 2, 5, 10, 20, 30 and then 60 seconds, roughly, with no limit for network errors. It tries an existing OpenConnect session first. A reconnect never asks a question. If the server wants a password or code, the row says so and you choose **Sign in**. A rejected sign-in stops the retries. A first connection that fails is not retried.

On Linux a silent server is noticed late. The design value is about 20 seconds. In one test run it was not shown until the server answered again (see [verification](VERIFICATION.md#vpn-stage-3)).

**There is no kill switch.** Traffic can leave outside the VPN while it reconnects, and after it has dropped.

**Connect when rs-termix starts** (in the VPN form under **Advanced**, or **Connect on launch** in the row's **More** menu) can be set for one VPN on each device. It runs after the window opens, or after `serve --enable-vpn` starts listening. It never asks. Without a saved sign-in the row says that it needs one. rs-termix does not start by itself when you log in.

### Window, tray and second launch (desktop)

Under **On this device** on the Network page, **When I close the window** offers:

- **Keep running while a VPN or tunnel is active** (default)
- **Always keep running**
- **Quit**

The tray icon shows the state. Its menu has the VPNs (up to eight), **Open rs-termix** and **Quit**, or **Quit and disconnect VPN** when one is active. **Quit rs-termix** is also in the window's side rail and on Ctrl+Q (Ctrl+Shift+Q while a terminal has the focus, Cmd+Q on macOS). Without a tray, start rs-termix again to bring the window back. In the default setting and without a tray, a hidden rs-termix quits when the last connection ends.

Only one `desktop` or `serve` process can use a database. A second desktop launch shows the first window. A second `serve` stops with a message.

**Show notifications** covers a lost and restored connection, a VPN that stopped or needs you to sign in, and a question while the window is hidden. The browser shows messages on the page instead.

Tray, notifications and window behaviour were tested without a real desktop only.

### What the app never does

- You never type an administrator password into it. The operating system asks in its own dialog where one is needed.
- No kill switch.
- No browser (SAML) sign-in. Such a VPN is refused, and the client cannot open a browser. On Linux, **Desktop sign-in** stays in the row menu when the OpenConnect sign-in dialog of NetworkManager is installed. It was not tested with a real server.
- No WireGuard and no IKEv2.
- No more than one VPN at once, no smart cards, no proxies, no host-check (HIP or CSD) programs, no stored one-time-code seeds.
- No VPN control through MCP or AI.

### What was tested, by protocol

| Protocol | Tested how |
| --- | --- |
| OpenVPN | Real tunnels in containers against an OpenVPN server. No OpenVPN Access Server |
| AnyConnect | Real tunnels in containers against ocserv. No Cisco gateway |
| GlobalProtect, Fortinet, F5, NC | Sign-in only, against OpenConnect's simulated servers. No tunnel |
| Pulse, Array | Not tested |

The containers ran Debian 12 and 13 with NetworkManager, on x86-64. [Verification](VERIFICATION.md#vpn-stage-3) has the results and the limits.

OpenVPN's dynamic challenge needs NetworkManager-openvpn 1.12 or newer. Debian 12 and Ubuntu 24.04 ship 1.10.2, which shows a message instead.

### Operating systems

| System | State | What it needs |
| --- | --- | --- |
| Linux | Tested in containers as above. Not tried on a real desktop session | NetworkManager, its OpenConnect and OpenVPN plugins, `openconnect` 9 or newer, `openvpn`, and `secret-tool` to remember passwords. Your account must be allowed to manage NetworkManager connections |
| Windows | Compiled only. Never run | Not available to end users until the installer is signed, reviewed and published |
| macOS | Type-checked and linted only, with stand-in C tools. Never built or run | Not available to end users until the package is signed, notarized, reviewed and published |

On Windows and macOS the [installer preview](../packaging/README.md#vpn-setup-preview) is for internal testing and must not be distributed. A portable copy can start OpenConnect only from a folder that only administrators can change, and asks for elevation for each connection. OpenVPN needs the installed app.

**Check setup.** `rs-termix --check-vpn` checks that the VPN files are installed and that OpenConnect starts. On an installed Windows or macOS copy it also asks the local helper. It contacts no gateway and changes no route.

## What stays on the device

- Passwords, key passphrases and trusted fingerprints: OS keyring. SQLite holds only a reference.
- Certificates and private keys: SQLite on this device, sealed with the device key. The synced profile only names what is needed, and a second device asks for the file once (**Add file**).
- Reconnect, connect on start, the close setting and reviews: this device.
- While a client needs key files, they are written to a private folder (mode 0600 on Linux, in the user's runtime folder) and removed when the tunnel or attempt ends. After `kill -9` they can stay. They are meant to be swept at the next start, which no lab case has shown. If the runtime folder is on disk, they stay there until then.
- NetworkManager, the VPN clients and the helpers hold their own copies of secrets in memory. rs-termix passes secrets to NetworkManager through its own secret agent and never puts them in command arguments, logs or sync.

Profile definitions, including OpenVPN options, are part of [workspace sync](GITHUB-SYNC.md). A vault that holds an OpenVPN profile or another new field cannot be opened by older builds. The legacy CLI profile sync excludes network profiles. AI, MCP and sync cannot control a connection.

## How a tunnel is brought up

| System | Sign-in | Tunnel | If rs-termix dies |
| --- | --- | --- | --- |
| Linux | In rs-termix, without privileges | A temporary [NetworkManager](https://networkmanager.pages.freedesktop.org/NetworkManager/NetworkManager/gdbus-org.freedesktop.NetworkManager.html) connection bound to rs-termix's D-Bus client | NetworkManager removes it |
| Windows, macOS | The same | A helper (Windows service, launchd job, or a one-time elevated copy) starts the bundled `openconnect` or `openvpn` | The helper stops the client |

If rs-termix cannot confirm that a tunnel is gone, it says so. Restart the computer if your internet connection does not work then.

## Ownership

The core owns validation, stale-write rejection and storage. The runtime serializes actions across the desktop or local API. A running tunnel keeps its original endpoint if a different process edits the catalog. [Architecture](ARCHITECTURE.md#vpn-modules) lists the modules.
