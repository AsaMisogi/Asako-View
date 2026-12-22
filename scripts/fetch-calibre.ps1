# Install only the optional portable converter. No file associations, PATH or registry changes.
[CmdletBinding()]
param([ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version = '9.21.0')
$ErrorActionPreference = 'Stop'
$runtime = Join-Path (Split-Path $PSScriptRoot -Parent) 'runtime'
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
    & curl.exe --fail --location --retry 2 --show-error --output $exe "https://github.com/kovidgoyal/calibre/releases/download/v$Version/$file"
    if ($LASTEXITCODE) { throw "Download failed ($LASTEXITCODE)" }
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
