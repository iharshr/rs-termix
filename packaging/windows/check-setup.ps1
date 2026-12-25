# Destructive install/upgrade/uninstall verification: dedicated ephemeral CI VM ONLY.
param([Parameter(Mandatory=$true)][string]$Installer)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'This test only runs on a dedicated disposable GitHub-hosted Windows runner.'
}
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'An elevated disposable runner is required' }
$Installer = (Resolve-Path -LiteralPath $Installer).Path
$root = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'rs-termix'
$name = 'rs-termix-vpn'
if ((Test-Path -LiteralPath $root) -or (Get-Service -Name $name -ErrorAction SilentlyContinue)) {
    Write-Host 'SKIP: existing rs-termix program/service; no changes made.'
    exit 0
}
$lock = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'dependencies.json') | ConvertFrom-Json
$logs = Join-Path $env:RUNNER_TEMP ('rs-termix-setup-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $logs | Out-Null
# By full path: this script runs under PowerShell 7, whose own folder has no Dism module.
Import-Module "$env:SystemRoot\System32\WindowsPowerShell\v1.0\Modules\Dism\Dism.psd1" -ErrorAction Stop
function Get-DriverCount([string]$Inf) {
    @(Get-WindowsDriver -Online | Where-Object { (Split-Path -Leaf $_.OriginalFileName) -eq $Inf }).Count
}
$driversBefore = @{}
foreach ($driver in $lock.drivers.PSObject.Properties) { $driversBefore[$driver.Name] = Get-DriverCount $driver.Value.inf }
function Invoke-Setup([string]$Executable, [string]$Label) {
    $log = Join-Path $logs ($Label + '.log')
    $p = Start-Process -FilePath $Executable -ArgumentList @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',('/LOG="' + $log + '"')) -Wait -PassThru
    if ($p.ExitCode -ne 0) {
        if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Tail 50 | Write-Host }
        throw "$Label failed with exit $($p.ExitCode); log: $log"
    }
}
function Assert-Installation {
    $services = @(Get-CimInstance Win32_Service -Filter "Name='$name'")
    if ($services.Count -ne 1) { throw 'Expected exactly one owned VPN service' }
    $s = $services[0]
    $expected = '"' + (Join-Path $root 'rs-termix.exe') + '" --vpn-service'
    if ($s.PathName -cne $expected -or $s.StartName -ne 'LocalSystem' -or $s.StartMode -ne 'Manual' -or $s.State -ne 'Stopped') {
        throw 'Service must use the exact fixed image, LocalSystem, demand start, and remain stopped'
    }
    $reg = Get-ItemProperty -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\$name"
    if ($reg.Start -ne 3 -or $reg.Type -ne 16 -or $reg.ImagePath -cne $expected) { throw 'Unexpected SCM registry configuration' }
    $sddlOutput = & "$env:SystemRoot\System32\sc.exe" sdshow $name
    if ($LASTEXITCODE -ne 0) { throw 'Cannot inspect service DACL' }
    $sddl = (@($sddlOutput | Where-Object { $_ -match '^D:' }) -join '').Trim()
    $sd = New-Object Security.AccessControl.RawSecurityDescriptor -ArgumentList $sddl
    if (-not ($sd.ControlFlags -band [Security.AccessControl.ControlFlags]::DiscretionaryAclProtected)) { throw 'Service DACL is not protected' }
    $expectedMasks = @{'S-1-5-18'=@(0x10000000,0xF01FF); 'S-1-5-32-544'=@(0x10000000,0xF01FF); 'S-1-5-4'=@(20)}
    if ($sd.DiscretionaryAcl.Count -ne 3) { throw 'Unexpected service access entries' }
    foreach ($ace in $sd.DiscretionaryAcl) {
        $sid = $ace.SecurityIdentifier.Value
        if (-not $expectedMasks.ContainsKey($sid) -or $ace.AccessMask -notin $expectedMasks[$sid] -or $ace.AceType -ne [Security.AccessControl.AceType]::AccessAllowed) { throw 'Unexpected service permissions' }
        $expectedMasks.Remove($sid)
    }
    foreach ($entry in $lock.files.PSObject.Properties) {
        $file = Join-Path (Join-Path $root 'vpn') $entry.Name
        if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant() -cne $entry.Value) { throw "Payload mismatch: $($entry.Name)" }
    }
    $version = & (Join-Path $root 'vpn\openconnect.exe') --version 2>&1
    if ($LASTEXITCODE -ne 0 -or ($version -join "`n") -notmatch 'v9\.21') { throw 'Bundled OpenConnect cannot load its runtime libraries' }
    $help = & (Join-Path $root 'vpn\openconnect.exe') --help 2>&1
    if (($help -join "`n") -notmatch '--external-browser') { throw 'Bundled OpenConnect has no --external-browser option' }
    foreach ($entry in $lock.openvpn.files.PSObject.Properties) {
        $file = Join-Path (Join-Path $root 'vpn\openvpn') $entry.Name
        if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant() -cne $entry.Value) { throw "Payload mismatch: $($entry.Name)" }
    }
    # The exit status of --version differs between releases; check the banner.
    $version = & (Join-Path $root 'vpn\openvpn\openvpn.exe') --version 2>&1
    if (($version -join "`n") -notmatch ('^OpenVPN ' + [regex]::Escape($lock.openvpn.version) + ' ')) { throw 'Bundled OpenVPN cannot load its runtime libraries' }
    foreach ($driver in $lock.drivers.PSObject.Properties) {
        if ((Get-DriverCount $driver.Value.inf) -lt 1) { throw "Driver missing from the store: $($driver.Name)" }
    }
    # Every driver this setup added must be recorded, or uninstall leaves it behind.
    $recorded = @()
    $record = 'HKLM:\SOFTWARE\rs-termix\Drivers'
    if (Test-Path -LiteralPath $record) {
        $key = Get-Item -LiteralPath $record
        $recorded = @($key.GetValueNames() | ForEach-Object { [string]$key.GetValue($_) })
    }
    foreach ($driver in $lock.drivers.PSObject.Properties) {
        if ($driversBefore[$driver.Name] -eq 0 -and $recorded -notcontains $driver.Value.inf) { throw "Added driver is not recorded: $($driver.Name)" }
    }
    $conf = Join-Path $root 'vpn\openssl.cnf'
    if (-not (Test-Path -LiteralPath $conf -PathType Leaf) -or (Get-Item -LiteralPath $conf).Length -ne 0) { throw 'The empty OpenSSL configuration file is missing or not empty' }
    foreach ($licence in @('COPYING', 'COPYRIGHT.GPL')) {
        if (-not (Test-Path -LiteralPath (Join-Path $root "vpn\notices\OpenVPN\$licence") -PathType Leaf)) { throw "OpenVPN licence text is missing: $licence" }
    }
    # The service deliberately refuses non-console sessions. CI normally runs there.
    if (-not ('TermixConsole' -as [type])) { Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public static class TermixConsole { [DllImport("kernel32.dll")] public static extern uint WTSGetActiveConsoleSessionId(); }' }
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    if ($session -ne 0 -and $session -eq [TermixConsole]::WTSGetActiveConsoleSessionId()) {
        # Release builds use the GUI subsystem: & neither waits for them nor sets $LASTEXITCODE.
        $p = Start-Process -FilePath (Join-Path $root 'rs-termix.exe') -ArgumentList '--check-vpn' -NoNewWindow -Wait -PassThru
        if ($p.ExitCode -ne 0) { throw "Installed console VPN diagnostic failed with exit $($p.ExitCode)" }
    } else { Write-Host 'Skipping --check-vpn outside the physical console session.' }
}
try {
    Invoke-Setup $Installer 'install'
    Assert-Installation
    Invoke-Setup $Installer 'upgrade'
    Assert-Installation
    Invoke-Setup (Join-Path $root 'unins000.exe') 'uninstall'
    if (Get-Service -Name $name -ErrorAction SilentlyContinue) { throw 'Owned service survived uninstall' }
    if (Test-Path -LiteralPath $root) { throw 'Owned installation directory survived uninstall' }
    foreach ($driver in $lock.drivers.PSObject.Properties) {
        if ((Get-DriverCount $driver.Value.inf) -ne $driversBefore[$driver.Name]) { throw "Driver store was not restored: $($driver.Name)" }
    }
    Write-Host "Install, upgrade, payload and uninstall checks passed. Logs: $logs"
} catch {
    Write-Host "Setup validation failed; preserve this disposable VM/logs for inspection: $logs"
    throw
}
