# Install only the optional portable converter. No file associations, PATH or registry changes.
[CmdletBinding()]
param([ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version = '9.21.0', [switch]$ForApp)
$ErrorActionPreference = 'Stop'
# 桌面端提供同卷临时目录，校验和安装成功后由 Rust 原子移动；不在用户的书库里解包。
$runtime = if ($ForApp) { $env:ASAKOVIEW_STAGE } else { Join-Path (Split-Path $PSScriptRoot -Parent) 'runtime' }
$null = New-Item -ItemType Directory -Force -Path $runtime
$folder = Join-Path $runtime 'Calibre Portable'
$tool = Join-Path $folder 'Calibre\ebook-convert.exe'
if (Test-Path -LiteralPath $tool -PathType Leaf) { Write-Host "Ready: $tool"; return }
if ($folder.Length -gt 58) {
    throw 'Calibre Portable requires a shorter path. Install it separately and set ASAKOVIEW_EBOOK_CONVERT to the full path to ebook-convert.exe.'
}
$file = "calibre-portable-installer-$Version.exe"
$exe = Join-Path $runtime ("calibre-portable-installer-" + [guid]::NewGuid().ToString("N") + ".exe")
try {
    foreach ($source in @("https://download.calibre-ebook.com/$Version/$file","https://github.com/kovidgoyal/calibre/releases/download/v$Version/$file")) {
        & "$env:SystemRoot\System32\curl.exe" --proto "=https" --fail --location --connect-timeout 12 --max-time 900 --silent --show-error --output $exe $source
        if (!$LASTEXITCODE) { break }
    }
    if ($LASTEXITCODE) { throw "Download failed ($LASTEXITCODE)" }
    # 桌面端只接受官方 GitHub Release 上固定版本的安装器；还要验证签名和发行者。
    if ($ForApp -and ($Version -ne '9.21.0' -or (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne '460a2a71734c3933c033edbec0fe1e164158efe582c79127f4f1a87a452eb6f5')) {
        throw 'Unexpected Calibre installer.'
    }
    $sig = Get-AuthenticodeSignature -LiteralPath $exe
    if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch '^CN=Kovid Goyal,') {
        throw "Invalid or unexpected installer signature: $($sig.Status)"
    }
    # The installer appends the 'Calibre Portable' directory itself.
    $proc = Start-Process -WindowStyle Hidden -FilePath $exe -ArgumentList ('"' + $runtime + '"') -Wait -PassThru
    if ($proc.ExitCode -or !(Test-Path -LiteralPath $tool -PathType Leaf)) { throw 'Portable installation failed.' }
    Write-Host "Ready: $tool"
} finally {
    if (Test-Path -LiteralPath $exe -PathType Leaf) { Remove-Item -LiteralPath $exe }
}
