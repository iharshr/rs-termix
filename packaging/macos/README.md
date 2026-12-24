The installer requests administrator permission once. The app resides in
`/Library/rs-termix/rs-termix.app`; `/Applications/rs-termix.app` is a shortcut.
The launchd system socket activates a root broker on demand. Only the active
console user's exact protected application executable may submit a tunnel.

Upgrade by disconnecting all VPNs and quitting the app, then install the new pkg.
The installer unloads the previous service before replacing the app. Do not
manually move the protected app. Portable archives use per-session authorization.

To uninstall, first disconnect and quit the app, then an administrator runs:

```
sudo launchctl bootout system/io.github.rs-termix.vpn
sudo rm -f /Library/LaunchDaemons/io.github.rs-termix.vpn.plist
sudo rm -f /var/run/io.github.rs-termix.vpn.sock
sudo rm -rf /Library/rs-termix
sudo rm -f /Applications/rs-termix.app
sudo pkgutil --forget io.github.rs-termix.vpn
```

Unsigned development packages may need explicit approval in macOS security
settings. Ad-hoc signing supports ARM execution and detects modification; it
is not Developer ID signing or notarization. Validate installation, upgrade,
socket peer authorization, routes/DNS cleanup and crash recovery on native Intel
and Apple Silicon test devices before declaring release readiness.
