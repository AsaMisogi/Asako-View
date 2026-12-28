#Requires -Version 7.2
# 只在本机打包和签名，不上传、不改 Git，也不覆盖开发版 EXE。用法见 docs/UPDATE.md。
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[\w.-]+/[\w.-]+$')][string] $Repository,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{40}$')][string] $Thumbprint,
    [ValidateNotNullOrEmpty()][string] $BaseRelease,
    # 指定 ISCC 路径时额外生成系统安装版；不改变仅制作便携包的已有调用。
    [string] $Iscc,
    # 可选：受 Windows 信任的代码签名证书（与应用更新公钥分开）。
    [ValidatePattern('^[0-9a-fA-F]{40}$')][string] $ShellCertificate,
    # 显式历史验收：只核验额外旧版签名与便携包，不把它们加入候选补丁。
    [string[]] $BaseReleases = @(),
    # Authenticode：当前用户个人证书库指纹或外部签名程序（二选一）。
    [ValidatePattern('^[0-9a-fA-F]{40}$')][string] $CodeSignCertificate,
    [string] $CodeSignTimestampUrl = 'http://timestamp.digicert.com',
    # 命令模板用单引号包围；$f 为待签文件，$t 为 RFC 3161 时间戳服务地址。
    [ValidateNotNullOrEmpty()][string] $CodeSignCommand
)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/sign-release.ps1"
. "$PSScriptRoot/code-sign.ps1"
$signer = $null
if ($Thumbprint -in @($CodeSignCertificate, $ShellCertificate)) { throw '更新清单与代码签名必须使用独立证书' }
if ($CodeSignCertificate -or $CodeSignCommand) {
    $options = @{ Fingerprint = $CodeSignCertificate; Command = $CodeSignCommand; TimestampUrl = $CodeSignTimestampUrl }
    $signer = New-CodeSigner @options
}
if ($BaseRelease) { $BaseRelease = (Resolve-Path -LiteralPath $BaseRelease).Path }
$BaseReleases = @($BaseReleases | ForEach-Object { (Resolve-Path -LiteralPath $_).Path })
$cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$Thumbprint"
if (!$cert.HasPrivateKey -or $cert.NotAfter -lt [DateTime]::Now) { throw '发布证书无私钥或已过期' }
$rsa = [Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPrivateKey($cert)
if (!$rsa -or $rsa.KeySize -notin 2048,3072,4096) { throw '请选择 2048 / 3072 / 4096 位 RSA 证书' }
$oldKey, $oldRepo = $env:ASAKOVIEW_UPDATE_KEY, $env:ASAKOVIEW_UPDATE_REPO
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    if (!(Test-Path -LiteralPath 'runtime/pdfium.dll' -PathType Leaf)) { throw '请先运行 scripts/fetch-pdfium.ps1' }
    if (!(Test-Path -LiteralPath 'runtime/PDFium/LICENSE' -PathType Leaf)) { throw '请运行 scripts/fetch-pdfium.ps1 -Force 同步许可证' }
    if ($Iscc) { $Iscc = (Resolve-Path -LiteralPath $Iscc).Path }
    $env:ASAKOVIEW_UPDATE_KEY = [Convert]::ToHexString($rsa.ExportRSAPublicKey())
    $env:ASAKOVIEW_UPDATE_REPO = $Repository
    $meta = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    $version = ($meta.packages | Where-Object { $_.name -eq 'asakoview-app' }).version
    if ($LASTEXITCODE -or $version -notmatch '^\d+\.\d+\.\d+$') { throw '正式版本号应为 X.Y.Z' }
    $output = "target/packages/$version"
    if (Test-Path -LiteralPath $output) { throw "已有 $output，请先检查，不可覆盖正式附件" }
    # 同一次构建固定仓库名和公钥。旧版本 ZIP 和签名清单会由 release 工具验签再使用。
    $target = 'target/publish-build'
    cargo build --locked --release -p asakoview-app --no-default-features --target-dir $target
    if ($LASTEXITCODE) { throw '编译客户端失败' }
    cargo build --locked --release -p asakoview-update --features publisher --example release --target-dir $target
    if ($LASTEXITCODE) { throw '编译发布工具失败' }
    $tool = "$target/release/examples/release.exe"
    $staging = (New-Item -Type Directory -Path "$target/pack-$([guid]::NewGuid().ToString('N'))").FullName
    Copy-Item -LiteralPath "$target/release/asako-view.exe", 'runtime/pdfium.dll' -Destination $staging
    if ((Get-Item -LiteralPath "$staging/asako-view.exe").VersionInfo.FileVersionRaw -ne [version]"$version.0") {
        throw '主程序 PE 版本与发行版本不符'
    }
    # 只签暂存件。便携包和安装器从这里读取相同的最终字节，绝不修改 Cargo 构建缓存。
    if ($signer) { Invoke-CodeSign $signer "$staging/asako-view.exe" }
    Copy-Item -LiteralPath 'runtime/PDFium' -Destination $staging -Recurse
    $candidate = (New-Item -Type Directory -Path "$staging/candidate").FullName
    if ($Iscc) {
        # 仅安装版附带助手。它与客户端使用同一更新公钥，但不会随便携 ZIP 分发。
        cargo build --locked --release -p asakoview-update --bin asakoview-maintenance --target-dir $target
        if ($LASTEXITCODE) { throw '编译系统安装版更新助手失败' }
        Copy-Item -LiteralPath "$target/release/asakoview-maintenance.exe" -Destination $staging
        cargo build --locked --release -p asakoview-shell --target-dir $target
        if ($LASTEXITCODE) { throw '编译资源管理器扩展失败' }
        Copy-Item -LiteralPath "$target/release/asakoview_shell.dll" -Destination $staging
        if ($signer) {
            Invoke-CodeSign $signer "$staging/asakoview-maintenance.exe"
            Invoke-CodeSign $signer "$staging/asakoview_shell.dll"
        }
        $shellArgs = @{ Source = $staging; Version = $version; CodeSignTimestampUrl = $CodeSignTimestampUrl }
        if ($ShellCertificate) { $shellArgs.ShellCertificate = $ShellCertificate }
        & "$PSScriptRoot/build-explorer.ps1" @shellArgs
        if ($signer) { Assert-CodeSignature $signer "$staging/asakoview_shell-$version.dll" }
    }
    $previous = @()
    if ($BaseRelease) { $previous += $BaseRelease }
    & $tool pack $staging $candidate @previous
    if ($LASTEXITCODE) { throw '制作完整包或验证上一版补丁失败' }
    if ($Iscc) {
        $setup = "$candidate/AsakoView-v$version-Setup-x64.exe"
        $compiler = @('/Q', "/DVersion=$version", "/DOutput=$candidate", "/DSource=$staging")
        $oldSign = $env:ASAKOVIEW_INNO_SIGN
        try {
            if ($signer) {
                $null = New-Item -Type Directory -Path "$staging/inno-cache"
                # $q 和 $f 由 Inno 展开。路径中的普通美元符需先转义，模板不进入编译参数。
                $callback = '$q{0}\pwsh.exe$q -NoProfile -NonInteractive -File $q{1}\code-sign.ps1$q -InnoFile $f' -f
                    $PSHOME.Replace('$', '$$'), $PSScriptRoot.Replace('$', '$$')
                $compiler += @('/DSignToolCmd=AsakoSign', "/SAsakoSign=$callback")
                $env:ASAKOVIEW_INNO_SIGN = $options | ConvertTo-Json -Compress
            }
            & $Iscc @compiler "$PSScriptRoot/AsakoView.iss"
            if ($LASTEXITCODE -or !(Test-Path -LiteralPath $setup -PathType Leaf)) { throw '生成 Windows 安装程序失败' }
        } finally {
            $env:ASAKOVIEW_INNO_SIGN = $oldSign
        }
        if ($signer) { Assert-CodeSignature $signer $setup }
    }
    # 安装器已是最终字节后再签名；复用原来的签名函数，不改写 v1 封套中的任何字节。
    Write-UpdateManifest $rsa $candidate
    $signing = (New-Item -Type Directory -Path "$staging/sign-v2").FullName
    & $tool finalize $candidate $signing
    if ($LASTEXITCODE) { throw '生成 v2 清单失败' }
    Write-UpdateManifest $rsa $signing
    Move-Item -LiteralPath "$signing/update.json" -Destination "$candidate/update-v2.json"
    $history = @()
    foreach ($base in $BaseReleases) { $history += @('--base', $base) }
    & $tool verify $candidate --compact @previous @history
    if ($LASTEXITCODE) { throw '签名、附件清单或补丁还原终检失败' }
    Write-Host "安装器回归输入：$staging"
    $null = New-Item -Type Directory -Path 'target/packages' -Force
    $dest = Join-Path $PWD.Path $output
    # Windows 杀软或索引服务常在 Inno Setup 刚写出安装包时短暂占用句柄，重试几次避免偶发失败。
    for ($attempt = 1; $attempt -le 12; $attempt++) {
        try {
            [IO.Directory]::Move($candidate, $dest)
            break
        } catch {
            if ($attempt -eq 12) { throw }
            Start-Sleep -Milliseconds 300
        }
    }
    Get-ChildItem -LiteralPath $output | Select-Object Name,Length
    Write-Host "已本地生成 $Repository 的 v$version 候选：$output，尚未上传。"
} finally {
    $rsa.Dispose()
    $env:ASAKOVIEW_UPDATE_KEY = $oldKey
    $env:ASAKOVIEW_UPDATE_REPO = $oldRepo
    Pop-Location
}
