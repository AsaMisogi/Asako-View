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
$licenses = Join-Path $runtime 'PDFium'
$cache = Join-Path $runtime 'pdfium-cache.json'
$repo = 'bblanchon/pdfium-binaries'
$tag = if ($Version -ne 'latest') { 'chromium/' + ($Version -replace '^chromium/', '') }

# 隐式默认调用可离线复用上次完整安装。显式 latest 及 -Force 则重新解析远端标签。
# 没有记录的旧 DLL 无法推断来源版本，首次使用时重新成套获取一次。
function Get-Notices([string] $Root) {
    $main = Get-Item -LiteralPath (Join-Path $Root 'LICENSE')
    $others = @(Get-ChildItem -LiteralPath (Join-Path $Root 'licenses') -File | Sort-Object Name)
    if (!$main.Length -or !$others.Count) { throw 'Missing PDFium licenses' }
    "LICENSE:$($main.Length)"
    foreach ($file in $others) {
        if (!$file.Length) { throw "Empty license: $($file.Name)" }
        "$($file.Name):$($file.Length)"
    }
}
function Test-Cache([string] $Tag) {
    if (!(Test-Path -LiteralPath $cache -PathType Leaf)) { return $false }
    try {
        $record = Get-Content -LiteralPath $cache -Raw -Encoding UTF8 | ConvertFrom-Json
        if ($record.tag -cnotmatch '^chromium/[0-9]+$' -or ($Tag -and $Tag -cne $record.tag)) { return $false }
        if (!$record.bytes -or (Get-Item -LiteralPath $dll).Length -ne $record.bytes) { return $false }
        return (($record.notices -join "|") -ceq ((Get-Notices $licenses) -join "|"))
    } catch {
        # 记录不完整或配套声明有缺失，不能只因 DLL 非空就跳过下载。
        return $false
    }
}
if (!$tag -and ($Force -or $PSBoundParameters.ContainsKey('Version'))) {
    $tag = (Invoke-RestMethod "https://api.github.com/repos/$repo/releases/latest").tag_name
}
if (!$Force -and (Test-Cache $tag)) {
    Write-Host "Already installed: $dll ($((Get-Item -LiteralPath $dll).Length) bytes); use -Force to replace."
    return
}
if (!$tag) { $tag = (Invoke-RestMethod "https://api.github.com/repos/$repo/releases/latest").tag_name }
if ($tag -cnotmatch '^chromium/[0-9]+$') { throw "Unexpected release tag: $tag" }

$null = New-Item -ItemType Directory -Path $runtime -Force
$stage = Join-Path $runtime ("fetch-" + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $stage
$keepStage = $false
try {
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
    $record = Join-Path $stage 'cache.json'
    @{ tag = $tag; bytes = (Get-Item -LiteralPath $source).Length; notices = @(Get-Notices $dest) } |
        ConvertTo-Json | Set-Content -LiteralPath $record -Encoding UTF8

    # 用同盘改名整体切换声明目录，不把上个版本已移除的声明混进新安装。
    # 先移走旧缓存标记，最后再发布新标记。DLL 被阅读器占用时原样恢复旧安装。
    $oldLicenses = Join-Path $stage 'previous-licenses'
    $oldCache = Join-Path $stage 'previous-cache.json'
    $oldDll = Join-Path $stage 'previous.dll'
    $installedNotices = $installedDll = $false
    try {
        if (Test-Path -LiteralPath $cache) { [IO.File]::Move($cache, $oldCache) }
        if (Test-Path -LiteralPath $licenses) { [IO.Directory]::Move($licenses, $oldLicenses) }
        [IO.Directory]::Move($dest, $licenses)
        $installedNotices = $true
        if (Test-Path -LiteralPath $dll) {
            [IO.File]::Replace($source, $dll, $oldDll)
        } else {
            [IO.File]::Move($source, $dll)
        }
        $installedDll = $true
        [IO.File]::Move($record, $cache)
    } catch {
        $failure = $_
        try {
            if ($installedDll) {
                if (Test-Path -LiteralPath $oldDll) { [IO.File]::Replace($oldDll, $dll, [NullString]::Value) }
                else { [IO.File]::Move($dll, $source) }
            }
            if ($installedNotices) { [IO.Directory]::Move($licenses, $dest) }
            if (Test-Path -LiteralPath $oldLicenses) { [IO.Directory]::Move($oldLicenses, $licenses) }
            if (Test-Path -LiteralPath $oldCache) { [IO.File]::Move($oldCache, $cache) }
        } catch {
            $keepStage = $true
            throw "Rollback failed. Previous files retained in $stage : $_"
        }
        throw $failure
    }
    Write-Host "Installed $tag at $dll ($((Get-Item -LiteralPath $dll).Length) bytes)"
} finally {
    if (!$keepStage -and (Split-Path $stage -Parent) -eq $runtime -and (Split-Path $stage -Leaf) -match '^fetch-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
