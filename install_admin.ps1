param([string]$User)
$ErrorActionPreference = 'Continue'
$log = "$env:TEMP\glasshud_install.log"
"start $(Get-Date)" | Out-File $log

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$schtasks = Join-Path $env:SystemRoot 'System32\schtasks.exe'

if (-not (Get-Service PawnIO -ErrorAction SilentlyContinue)) {
    $setup = Join-Path $root 'vendor_dl\PawnIO_setup.exe'
    $p = Start-Process $setup -ArgumentList '-install' -Wait -PassThru
    "pawnio exit $($p.ExitCode)" | Out-File $log -Append
} else {
    "pawnio already installed" | Out-File $log -Append
}

& $schtasks /End /TN GlassHUD 2>$null | Out-Null
Get-Process glasshud, glasshud_top -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 800

$dst = Join-Path $env:ProgramFiles 'GlassHUD'
New-Item -ItemType Directory -Force $dst | Out-Null
Copy-Item (Join-Path $root 'target\release\glasshud.exe') (Join-Path $dst 'glasshud.exe') -Force
"copied to $dst : $(Test-Path (Join-Path $dst 'glasshud.exe'))" | Out-File $log -Append

$t = Start-Process (Join-Path $dst 'glasshud.exe') -ArgumentList "--autostart-on `"$User`"" -Wait -PassThru
"task exit $($t.ExitCode)" | Out-File $log -Append

if (-not [string]::IsNullOrWhiteSpace($User)) {
    $name = $User.Split('\')[-1]
    if (-not [string]::IsNullOrWhiteSpace($name)) {
        $profileDir = (Get-CimInstance Win32_UserProfile | Where-Object {
            $_.LocalPath -and ((Split-Path $_.LocalPath -Leaf) -ieq $name)
        } | Select-Object -First 1).LocalPath
        if ($profileDir) {
            $old = Join-Path $profileDir 'AppData\Local\Programs\GlassHUD'
            if (Test-Path $old) {
                Remove-Item $old -Recurse -Force
                "removed old $old" | Out-File $log -Append
            }
        }
    }
}
& $schtasks /Run /TN GlassHUD | Out-Null
"done" | Out-File $log -Append
