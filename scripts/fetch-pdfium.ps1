# Windows x64, non-V8. Examples:
#   .\scripts\fetch-pdfium.ps1
#   .\scripts\fetch-pdfium.ps1 -Version chromium/8218 -Force
[CmdletBinding()]
param(
    [ValidatePattern('^(latest|(chromium/)?[0-9]+)$')]
    [string]$Version = 'latest',
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
$runtime = Join-Path (Split-Path $PSScriptRoot -Parent) 'runtime'
$dll = Join-Path $runtime 'pdfium.dll'
if (!$Force -and (Test-Path -LiteralPath $dll -PathType Leaf) -and (Get-Item -LiteralPath $dll).Length) {
    Write-Host "Already installed: $dll ($((Get-Item -LiteralPath $dll).Length) bytes); use -Force to replace."
    return
}

$null = New-Item -ItemType Directory -Path $runtime -Force
$stage = Join-Path $runtime ("fetch-" + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $stage
try {
    $repo = 'bblanchon/pdfium-binaries'
    if ($Version -eq 'latest') {
        $tag = (Invoke-RestMethod "https://api.github.com/repos/$repo/releases/latest").tag_name
    } else {
        $tag = 'chromium/' + ($Version -replace '^chromium/', '')
    }
    if ($tag -notmatch '^chromium/[0-9]+$') { throw "Unexpected release tag: $tag" }
    $asset = 'pdfium-win-x64.tgz'
    $archive = Join-Path $stage $asset
    Write-Host "Downloading $repo $tag / $asset"
    & curl.exe --fail --location --retry 3 --silent --show-error --output $archive "https://github.com/$repo/releases/download/$tag/$asset"
    if ($LASTEXITCODE) { throw "Download failed ($LASTEXITCODE)" }

    # 仅提取明确允许的二进制和声明文件，不把归档内的任意路径解压到运行目录。
    $entry = & tar.exe -tzf $archive | Where-Object { $_ -cmatch '^(\./)?bin/pdfium\.dll$' }
    if ($LASTEXITCODE -or @($entry).Count -ne 1 -or !$entry) { throw 'Invalid PDFium archive' }
    & tar.exe -xzf $archive -C $stage $entry
    $source = Join-Path $stage 'bin/pdfium.dll'
    if ($LASTEXITCODE -or !(Get-Item -LiteralPath $source).Length) { throw 'Missing PDFium DLL' }
    $notices = & tar.exe -tzf $archive | Where-Object { $_ -cmatch '^(\./)?(LICENSE|licenses/[a-zA-Z0-9._-]+)$' }
    if ($LASTEXITCODE -or @($notices).Count -lt 2) { throw 'Missing PDFium licenses' }
    $dest = Join-Path $stage 'PDFium'
    $null = New-Item -ItemType Directory -Path $dest
    & tar.exe -xzf $archive -C $dest @notices
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath "$dest/LICENSE")) { throw 'Cannot read PDFium licenses' }
    Copy-Item -LiteralPath $dest -Destination $runtime -Recurse -Force
    # Keep the old installation intact if download or extraction fails.
    if (Test-Path -LiteralPath $dll) {
        [IO.File]::Replace($source, $dll, [NullString]::Value)
    } else {
        [IO.File]::Move($source, $dll)
    }
    Write-Host "Installed $tag at $dll ($((Get-Item -LiteralPath $dll).Length) bytes)"
} finally {
    if ((Split-Path $stage -Parent) -eq $runtime -and (Split-Path $stage -Leaf) -match '^fetch-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
