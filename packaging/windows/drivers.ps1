# Add the bundled OpenVPN drivers to the driver store, and remove at uninstall
# only the packages this setup added. Drivers another program installed stay.
param([Parameter(Mandatory=$true)][ValidateSet('Install','Remove')][string]$Action)
$ErrorActionPreference = 'Stop'
$env:PSModulePath = "$PSHOME\Modules"
$record = 'HKLM:\SOFTWARE\rs-termix\Drivers'
$pnputil = "$env:SystemRoot\System32\pnputil.exe"
# 0: done. 259: already current. 3010: done, restart pending.
$accepted = @(0, 259, 3010)
$lock = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'vpn\notices\dependencies.json') | ConvertFrom-Json

# Get-WindowsDriver is used because pnputil's listing is translated.
function Published([string]$Inf) {
    @(Get-WindowsDriver -Online | Where-Object { (Split-Path -Leaf $_.OriginalFileName) -eq $Inf } | ForEach-Object { $_.Driver })
}
function Recorded {
    $found = @{}
    if (Test-Path -LiteralPath $record) {
        $key = Get-Item -LiteralPath $record
        foreach ($name in $key.GetValueNames()) {
            if ($name -match '^oem[0-9]+\.inf$') { $found[$name] = [string]$key.GetValue($name) }
        }
    }
    $found
}

foreach ($driver in $lock.drivers.PSObject.Properties) {
    $inf = [string]$driver.Value.inf
    if ($inf -notmatch '^[A-Za-z0-9._-]+\.inf$') { throw 'Invalid driver description' }
    $ours = Recorded
    $owned = @($ours.Keys | Where-Object { $ours[$_] -eq $inf })
    if ($Action -eq 'Install') {
        $before = @(Published $inf)
        # Present and not ours: leave it, and never record it.
        if ($before.Count -gt 0 -and $owned.Count -eq 0) { continue }
        $path = Join-Path $PSScriptRoot (Join-Path 'vpn\drivers' (Join-Path $driver.Name $inf))
        & $pnputil /add-driver $path /install | Out-Null
        if ($LASTEXITCODE -notin $accepted) { throw "Driver installation failed: $($driver.Name)" }
        foreach ($name in @(Published $inf | Where-Object { $_ -notin $before })) {
            # -Force on an existing key would empty it and forget earlier drivers.
            if (-not (Test-Path -LiteralPath $record)) { New-Item -Path $record -Force | Out-Null }
            New-ItemProperty -LiteralPath $record -Name $name -Value $inf -PropertyType String -Force | Out-Null
        }
    } else {
        foreach ($name in $owned) {
            # Published numbers are reused, so confirm this one is still ours.
            if ($name -in @(Published $inf)) {
                # Without /force or /uninstall a driver some adapter uses stays.
                & $pnputil /delete-driver $name | Out-Null
                if ($LASTEXITCODE -notin $accepted) { Write-Host "Driver $name is in use and was left installed." }
            }
            Remove-ItemProperty -LiteralPath $record -Name $name
        }
    }
}
if ($Action -eq 'Remove' -and (Test-Path -LiteralPath $record) -and (Get-Item -LiteralPath $record).ValueCount -eq 0) {
    Remove-Item -LiteralPath $record
}
