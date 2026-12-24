param([Parameter(Mandatory=$true)][ValidateSet('Prepare','Install','Remove')][string]$Action)
$ErrorActionPreference = 'Stop'
# Only load inbox modules, even if setup was invoked from a PowerShell 7 session.
$env:PSModulePath = "$PSHOME\Modules"
$root = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'rs-termix'
$exe = Join-Path $root 'rs-termix.exe'
$image = '"' + $exe + '" --vpn-service'
$name = 'rs-termix-vpn'
function Native([string[]]$Arguments) {
    & "$env:SystemRoot\System32\sc.exe" @Arguments | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Service operation failed: $($Arguments[0])" }
}
# Never operate on another application's service, even if the name collides.
$service = Get-Service -Name $name -ErrorAction SilentlyContinue
if ($service) {
    $existing = (Get-ItemProperty -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\$name").ImagePath
    if ($existing -cne $image) { throw 'Existing service has an unexpected owner/path' }
}
if ($Action -eq 'Prepare') {
    # Program Files ancestors and any old installation must be protected and non-reparse.
    if (Test-Path -LiteralPath $root) {
        foreach ($entry in Get-ChildItem -LiteralPath $root -Recurse -Force) {
            if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Reparse installation content refused' }
            $entryAcl = Get-Acl -LiteralPath $entry.FullName
            if ($entryAcl.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin @('S-1-5-18','S-1-5-32-544','S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')) { throw 'Untrusted installation content owner' }
            foreach ($rule in $entryAcl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])) {
                $danger = [Security.AccessControl.FileSystemRights]::Write -bor [Security.AccessControl.FileSystemRights]::Delete -bor [Security.AccessControl.FileSystemRights]::ChangePermissions -bor [Security.AccessControl.FileSystemRights]::TakeOwnership
                if ($rule.AccessControlType -eq 'Allow' -and ($rule.FileSystemRights -band $danger) -and $rule.IdentityReference.Value -notin @('S-1-5-18','S-1-5-32-544','S-1-3-0','S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')) { throw 'Writable installation content refused' }
            }
        }
    }
    $item = $root
    while ($item) {
        if (Test-Path -LiteralPath $item) {
            if ((Get-Item -LiteralPath $item -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Reparse installation directory refused' }
            $acl = Get-Acl -LiteralPath $item
            $owner = $acl.GetOwner([Security.Principal.SecurityIdentifier]).Value
            if ($owner -notin @('S-1-5-18','S-1-5-32-544','S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')) { throw 'Untrusted installation directory owner' }
            foreach ($rule in $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])) {
                $write = [Security.AccessControl.FileSystemRights]::Write -bor [Security.AccessControl.FileSystemRights]::Delete -bor [Security.AccessControl.FileSystemRights]::ChangePermissions -bor [Security.AccessControl.FileSystemRights]::TakeOwnership
                if ($rule.AccessControlType -eq 'Allow' -and ($rule.FileSystemRights -band $write) -and $rule.IdentityReference.Value -notin @('S-1-5-18','S-1-5-32-544','S-1-3-0','S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')) { throw 'Writable installation directory refused' }
            }
        }
        # Program Files parent is the volume root; its ACL may legitimately allow create-directory.
        if ($item -eq [Environment]::GetFolderPath('ProgramFiles')) { break }
        $item = Split-Path -Parent $item
    }
}
if ($service -and $Action -in @('Prepare','Remove')) {
    if ($service.Status -ne 'Stopped') {
        if (-not $service.CanStop) { throw 'VPN is active and cannot be stopped by setup. Disconnect the VPN in rs-termix, then retry.' }
        Stop-Service -Name $name
        (Get-Service $name).WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
    }
}
if ($Action -eq 'Install') {
    if ($service) {
        Native -Arguments @('config',$name,'start=','demand','obj=','LocalSystem')
    } else {
        New-Service -Name $name -BinaryPathName $image -StartupType Manual -DisplayName 'rs-termix VPN' | Out-Null
    }
    # IU: SERVICE_QUERY_STATUS (LC) and SERVICE_START (RP), nothing else.
    Native -Arguments @('sdset',$name,'D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;LCRP;;;IU)')
}
if ($Action -eq 'Remove' -and $service) {
    Native -Arguments @('delete',$name)
}
# Wintun creates/tears down the application's own adapter on demand. Never delete
# shared driver-store packages, TAP adapters, another application's service or VPN.
