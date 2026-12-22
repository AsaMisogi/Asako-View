#Requires -Version 7.2
# 只在本机打包和签名，不上传、不改 Git，也不覆盖开发版 EXE。用法见 docs/UPDATE.md。
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[\w.-]+/[\w.-]+$')][string] $Repository,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{40}$')][string] $Thumbprint,
    [string] $BaseRelease
)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/sign-release.ps1"
if ($BaseRelease) { $BaseRelease = (Resolve-Path -LiteralPath $BaseRelease).Path }
$cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$Thumbprint"
if (!$cert.HasPrivateKey -or $cert.NotAfter -lt [DateTime]::Now) { throw '发布证书无私钥或已过期' }
$rsa = [Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPrivateKey($cert)
if (!$rsa -or $rsa.KeySize -notin 2048,3072,4096) { throw '请选择 2048 / 3072 / 4096 位 RSA 证书' }
$oldKey, $oldRepo = $env:ASAKOVIEW_UPDATE_KEY, $env:ASAKOVIEW_UPDATE_REPO
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    if (!(Test-Path -LiteralPath 'runtime/pdfium.dll' -PathType Leaf)) { throw '请先运行 scripts/fetch-pdfium.ps1' }
    $env:ASAKOVIEW_UPDATE_KEY = [Convert]::ToHexString($rsa.ExportRSAPublicKey())
    $env:ASAKOVIEW_UPDATE_REPO = $Repository
    $meta = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    $version = ($meta.packages | Where-Object { $_.name -eq 'asakoview-app' }).version
    if ($LASTEXITCODE -or $version -notmatch '^\d+\.\d+\.\d+$') { throw '正式版本号应为 X.Y.Z' }
    $output = "target/packages/$version"
    if (Test-Path -LiteralPath $output) { throw "已有 $output，请先检查，不可覆盖正式附件" }
    # 同一次构建固定仓库名和公钥。旧版本 ZIP 和签名清单会由 release 工具验签再使用。
    $target = 'target/publish-build'
    cargo build --locked --release -p asakoview-app --target-dir $target
    if ($LASTEXITCODE) { throw '编译客户端失败' }
    cargo build --locked --release -p asakoview-update --features publisher --example release --target-dir $target
    if ($LASTEXITCODE) { throw '编译发布工具失败' }
    $tool = "$target/release/examples/release.exe"
    $staging = (New-Item -Type Directory -Path "$target/pack-$([guid]::NewGuid().ToString('N'))").FullName
    Copy-Item -LiteralPath "$target/release/asako-view.exe", 'runtime/pdfium.dll' -Destination $staging
    $candidate = (New-Item -Type Directory -Path "$staging/candidate").FullName
    $options = @('pack', $staging, $candidate)
    if ($BaseRelease) { $options += $BaseRelease }
    & $tool @options
    if ($LASTEXITCODE) { throw '制作或回读更新包失败' }
    Write-UpdateManifest $rsa $candidate
    & $tool verify $candidate
    if ($LASTEXITCODE) { throw '清单签名或最终附件校验失败' }
    $null = New-Item -Type Directory -Path 'target/packages' -Force
    [IO.Directory]::Move($candidate, (Join-Path $PWD.Path $output))
    Get-ChildItem -LiteralPath $output | Select-Object Name,Length
    Write-Host "已本地生成 $Repository 的 v$version 候选：$output，尚未上传。"
} finally {
    $rsa.Dispose()
    $env:ASAKOVIEW_UPDATE_KEY = $oldKey
    $env:ASAKOVIEW_UPDATE_REPO = $oldRepo
    Pop-Location
}
