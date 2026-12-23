#Requires -Version 7.2
# 独立编译前后两版探针。临时 RSA 仅在内存中存在，既不写证书库，也不向远端发布。
[CmdletBinding()]
param([switch] $Installed)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/sign-release.ps1"
Push-Location (Split-Path $PSScriptRoot -Parent)
$oldKey, $oldVariant = $env:ASAKOVIEW_UPDATE_KEY, $env:ASAKOVIEW_QA_NEXT
$oldLocal = $env:LOCALAPPDATA
$rsa = [Security.Cryptography.RSA]::Create(2048)
try {
    $qa = (New-Item -Type Directory -Path "target/update-qa-$([guid]::NewGuid().ToString('N'))").FullName
    $env:ASAKOVIEW_UPDATE_KEY = [Convert]::ToHexString($rsa.ExportRSAPublicKey())
    $env:ASAKOVIEW_QA_NEXT = $null
    $old = Join-Path $qa 'old'
    $next = Join-Path $qa 'next'
    foreach ($dir in @($old, $next)) {
        $null = New-Item -Type Directory -Path "$dir/package" -Force
        Set-Content -LiteralPath "$dir/fixture" -Value 'keep'
        if ($dir -eq $next) { $env:ASAKOVIEW_QA_NEXT = '1' }
        cargo build --locked -p asakoview-update --features publisher --example update-probe --target-dir target/update-qa-build
        if ($LASTEXITCODE) { throw '探针编译失败' }
        Copy-Item -LiteralPath 'target/update-qa-build/debug/examples/update-probe.exe' -Destination "$dir/asako-view.exe"
        Copy-Item -LiteralPath 'runtime/pdfium.dll' -Destination $dir
        $options = @('pack')
        if ($dir -eq $next) { $options += "$old/package" }
        & "$dir/asako-view.exe" @options
        if ($LASTEXITCODE) { throw '打包失败' }
        Write-UpdateManifest $rsa "$dir/package"
    }
    if ($Installed) {
        # 模拟安装目录和个人下载目录分离。助手走和正式版相同的系统授权、验签及回执路径。
        cargo build --locked -p asakoview-update --bin asakoview-maintenance --target-dir target/update-qa-build
        if ($LASTEXITCODE) { throw '系统安装版更新助手编译失败' }
        Copy-Item -LiteralPath 'target/update-qa-build/debug/asakoview-maintenance.exe' -Destination $old
        $env:LOCALAPPDATA = (New-Item -Type Directory -Path "$qa/本地 数据").FullName
    }
    & "$old/asako-view.exe" upgrade "$next/package"
    if ($LASTEXITCODE) { throw '未能启动升级' }
    $limit = [DateTime]::UtcNow.AddSeconds(25)
    do {
        Start-Sleep -Milliseconds 160
        $stage = Get-ChildItem -LiteralPath $old -Directory -Filter '.asakoview-update-*' -Force | Select-Object -First 1
        $receipt = if ($Installed -and $stage) { "$env:LOCALAPPDATA/AsakoView/updates/$($stage.Name)" } else { "$stage" }
        if ($stage -and (Test-Path -LiteralPath "$stage/update-error.txt")) { throw (Get-Content -LiteralPath "$stage/update-error.txt") }
        if ([DateTime]::UtcNow -gt $limit) { throw "未收到启动回执，检查 $old" }
    } until ($stage -and (Test-Path -LiteralPath "$receipt/started"))
    if (!(Test-Path -LiteralPath "$old/new-started") -or !(Test-Path -LiteralPath "$stage/previous/asako-view.exe") -or (Get-Content -LiteralPath "$old/fixture") -ne 'keep') { throw '启动、备份或用户文件保留失败' }
    Get-ChildItem -LiteralPath "$next/package" | Select-Object Name,Length
    Write-Host "已验签、增量安装、新版回执、保留旧版和旁侧文件：$old"
} finally {
    $env:LOCALAPPDATA = $oldLocal
    $rsa.Dispose()
    $env:ASAKOVIEW_UPDATE_KEY = $oldKey
    $env:ASAKOVIEW_QA_NEXT = $oldVariant
    Pop-Location
}
