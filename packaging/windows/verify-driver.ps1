param([Parameter(Mandatory=$true)][string]$Path)
$ErrorActionPreference = 'Stop'
$env:PSModulePath = Join-Path $PSHOME 'Modules'
Import-Module (Join-Path $PSHOME 'Modules\Microsoft.PowerShell.Security\Microsoft.PowerShell.Security.psd1') -ErrorAction Stop
$s = Get-AuthenticodeSignature -LiteralPath $Path
if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch 'WireGuard') {
    throw 'Invalid or untrusted upstream Wintun signature'
}
