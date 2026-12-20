# Installs Prodip on Windows:
#   irm https://github.com/shourovrm/prodip/releases/latest/download/install.ps1 | iex
# It downloads the Windows binary from the latest GitHub release, checks its
# minisign signature when minisign is installed, puts it in
# %LOCALAPPDATA%\Programs\prodip and adds that folder to the user's PATH.
$ErrorActionPreference = 'Stop'

$releases = 'https://github.com/shourovrm/prodip/releases/latest/download'
$publicKey = 'RELEASE_PUBLIC_KEY'
$asset = 'prodip-x86_64-windows.exe'
$installDir = Join-Path $env:LOCALAPPDATA 'Programs\prodip'

$work = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid())
New-Item -ItemType Directory -Path $work | Out-Null
try {
    Write-Host "Downloading $asset ..."
    Invoke-WebRequest "$releases/$asset" -OutFile "$work\prodip.exe"
    Invoke-WebRequest "$releases/$asset.minisig" -OutFile "$work\prodip.exe.minisig"

    if (Get-Command minisign -ErrorAction SilentlyContinue) {
        minisign -Vm "$work\prodip.exe" -x "$work\prodip.exe.minisig" -P $publicKey | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'the release signature does not match; nothing was installed' }
        Write-Host 'Signature checked.'
    } else {
        Write-Warning "minisign is not installed, so the signature was not checked; the download came over HTTPS from GitHub. 'prodip update' always checks it."
    }

    New-Item -ItemType Directory -Force -Path $installDir | Out-Null
    Move-Item -Force "$work\prodip.exe" (Join-Path $installDir 'prodip.exe')
    Write-Host "Installed $installDir\prodip.exe"

    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($userPath -split ';') -notcontains $installDir) {
        [Environment]::SetEnvironmentVariable('Path', "$userPath;$installDir", 'User')
        Write-Host "Added $installDir to your PATH; open a new terminal to run 'prodip'."
    }
    Write-Host 'Windows has no sandbox for commands, so Prodip asks before more of them. WSL2 gives the full sandbox.'
} finally {
    Remove-Item -Recurse -Force $work
}
