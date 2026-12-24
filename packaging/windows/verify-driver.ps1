param([Parameter(Mandatory=$true)][string]$Path)
$ErrorActionPreference = 'Stop'
$s = Get-AuthenticodeSignature -LiteralPath $Path
if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch 'WireGuard') {
    throw 'Invalid or untrusted upstream Wintun signature'
}
