$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root

cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'main build failed' }

$env:GLASSHUD_UIACCESS = '1'
cargo build --release --target-dir "$root\target\top"
$code = $LASTEXITCODE
Remove-Item Env:\GLASSHUD_UIACCESS
if ($code -ne 0) { throw 'top build failed' }

$payload = "$root\installer\payload"
New-Item -ItemType Directory -Force $payload | Out-Null
Copy-Item "$root\target\release\glasshud.exe" "$payload\glasshud.exe" -Force
Copy-Item "$root\target\top\release\glasshud.exe" "$payload\glasshud_top.exe" -Force
Copy-Item "$root\vendor_dl\PawnIO_setup.exe" "$payload\PawnIO_setup.exe" -Force

$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=GlassHUD Local Signing' -FriendlyName 'GlassHUD Local Signing' `
    -CertStoreLocation 'Cert:\CurrentUser\My' -KeyExportPolicy NonExportable -KeyAlgorithm RSA -KeyLength 3072 `
    -HashAlgorithm SHA256 -NotBefore (Get-Date '2020-01-01') -NotAfter (Get-Date '2045-01-01')
try {
    $sig = Set-AuthenticodeSignature -FilePath "$payload\glasshud_top.exe" -Certificate $cert -HashAlgorithm SHA256
    if (-not $sig.SignerCertificate) { throw "signing failed: $($sig.StatusMessage)" }
    Export-Certificate -Cert $cert -FilePath "$payload\glasshud.cer" -Type CERT | Out-Null
} finally {
    Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey -ErrorAction SilentlyContinue
}

Push-Location "$root\installer"
cargo build --release
if ($LASTEXITCODE -ne 0) { Pop-Location; throw 'installer build failed' }
Pop-Location

New-Item -ItemType Directory -Force "$root\dist" | Out-Null
Copy-Item "$root\installer\target\release\glasshud_setup.exe" "$root\dist\GlassHUD_Setup.exe" -Force
$f = Get-Item "$root\dist\GlassHUD_Setup.exe"
"{0}  {1:N1} MB" -f $f.FullName, ($f.Length / 1MB)
