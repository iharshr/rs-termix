The installer requests administrator permission once. The app resides in
`/Library/rs-termix/rs-termix.app`. The Applications folder contains a shortcut.
The launchd system socket activates a root broker on demand. Only the active
console user's exact protected application executable may submit a tunnel.

Upgrade by disconnecting all VPNs and quitting the app, then install the new pkg.
The installer unloads the previous service before replacing the app. Do not
manually move the protected app. Portable archives use per-session authorization for OpenConnect, and only from a folder that only administrators can change. OpenVPN needs this package.

To uninstall, disconnect and quit the app. Confirm that the package receipt
and the shortcut both belong to this installation. An administrator can then
remove the service and its app with the following commands.

```
sudo launchctl bootout system/io.github.rs-termix.vpn
sudo rm -f /Library/LaunchDaemons/io.github.rs-termix.vpn.plist
sudo rm -f /var/run/io.github.rs-termix.vpn.sock
sudo rm -rf /Library/rs-termix/rs-termix.app
sudo rmdir /Library/rs-termix
if [ "$(readlink /Applications/rs-termix.app)" = /Library/rs-termix/rs-termix.app ]; then
    sudo unlink /Applications/rs-termix.app
fi
sudo pkgutil --forget io.github.rs-termix.vpn
```

Unsigned development packages may need explicit approval in macOS security
settings. Ad-hoc signing supports ARM execution and detects modification.
Developer ID signing and notarization remain pending. Validate installation, upgrade,
socket peer authorization, routes/DNS cleanup and crash recovery on native Intel
and Apple Silicon test devices before declaring release readiness.
