param([Parameter(Mandatory=$true)][string]$Path, [Parameter(Mandatory=$true)][string]$Publisher)
$ErrorActionPreference = 'Stop'
$env:PSModulePath = Join-Path $PSHOME 'Modules'
Import-Module (Join-Path $PSHOME 'Modules\Microsoft.PowerShell.Security\Microsoft.PowerShell.Security.psd1') -ErrorAction Stop
$s = Get-AuthenticodeSignature -LiteralPath $Path
if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch [regex]::Escape($Publisher)) {
    throw 'Invalid or untrusted upstream driver signature'
}
