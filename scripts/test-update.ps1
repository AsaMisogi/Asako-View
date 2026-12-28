#Requires -Version 7.2
# 临时 RSA 只在内存中。三个独立 PE 与两个真实历史基线；不写证书库、卸载登记、关联或偏好。
# -Installed 使用编译期固定的隔离安装根；再传 -Iscc 可连跑完整 Setup 的提权交接。
[CmdletBinding()]
param([switch] $Installed, [string] $Iscc)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/sign-release.ps1"
Push-Location (Split-Path $PSScriptRoot -Parent)
$oldKey, $oldVariant = $env:ASAKOVIEW_UPDATE_KEY, $env:ASAKOVIEW_QA_NEXT
$oldLocal, $oldRoot = $env:LOCALAPPDATA, $env:ASAKOVIEW_QA_ROOT
$rsa = [Security.Cryptography.RSA]::Create(2048)
try {
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    $build = Join-Path $target 'update-qa-build'
    $qa = (New-Item -Type Directory -Path "$target/update-qa-$([guid]::NewGuid().ToString('N'))").FullName
    $env:ASAKOVIEW_UPDATE_KEY = [Convert]::ToHexString($rsa.ExportRSAPublicKey())
    $old = Join-Path $qa '旧 版'
    $mid = Join-Path $qa 'middle'
    $next = Join-Path $qa 'next'
    $env:ASAKOVIEW_QA_ROOT = if ($Installed) { $old } else { $null }
    $env:LOCALAPPDATA = (New-Item -Type Directory -Path "$qa/本地 数据").FullName
    $previous = @()
    foreach ($dir in @($old, $mid, $next)) {
        $null = New-Item -Type Directory -Path "$dir/package" -Force
        $null = New-Item -Type Directory -Path "$dir/sign"
        Set-Content -LiteralPath "$dir/fixture" -Value 'keep'
        $env:ASAKOVIEW_QA_NEXT = if ($dir -eq $next) { '9999.0.0' } elseif ($dir -eq $mid) { '9998.0.0' } else { $null }
        cargo build --locked -p asakoview-update --features update-fixture --example update-probe --target-dir $build
        if ($LASTEXITCODE) { throw '探针编译失败' }
        Copy-Item -LiteralPath "$build/debug/examples/update-probe.exe" -Destination "$dir/asako-view.exe"
        Copy-Item -LiteralPath 'runtime/pdfium.dll' -Destination $dir
        Copy-Item -LiteralPath 'runtime/PDFium' -Destination $dir -Recurse
        & "$dir/asako-view.exe" pack @previous
        if ($LASTEXITCODE) { throw '打包失败' }
        if ($dir -eq $next -and $Installed -and $Iscc) {
            # 输入路径写死到本轮临时目录，不含 [Run]、注册表、卸载程序或任何用户设置。
            $iss = @"
[Setup]
AppId=AsakoView.Isolated.Update
AppName=AsakoView QA
AppVersion=9999.0.0
VersionInfoVersion=9999.0.0.0
PrivilegesRequired=lowest
UsePreviousAppDir=no
CreateUninstallRegKey=no
Uninstallable=no
DefaultDirName=$old
OutputDir=$next\package
OutputBaseFilename=AsakoView-v9999.0.0-Setup-x64
CloseApplications=no
RestartApplications=no
[CustomMessages]
UpdateBlocked=Blocked
AskExit=Exit
ReaderBusy=Busy
ComponentBusy=Busy
[Files]
Source: "$next\asako-view.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "$next\pdfium.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "$next\PDFium\*"; DestDir: "{app}\PDFium"; Flags: ignoreversion recursesubdirs
[Code]
function ExistingInstall(var Dir: String): Boolean;
begin
  Dir := '$old';
  Result := True;
end;
#include "$PSScriptRoot\installer-lifecycle.iss"
"@
            Set-Content -LiteralPath "$qa/setup.iss" -Value $iss -Encoding utf8
            & $Iscc /Q /DVersion=9999.0.0 "$qa/setup.iss"
            if ($LASTEXITCODE) { throw '隔离安装器编译失败' }
        }
        Write-UpdateManifest $rsa "$dir/package"
        & "$dir/asako-view.exe" finalize "$dir/sign"
        if ($LASTEXITCODE) { throw '生成 v2 清单失败' }
        Write-UpdateManifest $rsa "$dir/sign"
        Move-Item -LiteralPath "$dir/sign/update.json" -Destination "$dir/package/update-v2.json"
        & "$dir/asako-view.exe" verify @previous
        if ($LASTEXITCODE) { throw '验签或全路线还原失败' }
        $v2 = (Get-Content -LiteralPath "$dir/package/update-v2.json" -Raw | ConvertFrom-Json).payload | ConvertFrom-Json
        $files = @(Get-ChildItem -LiteralPath "$dir/package" -Force)
        $expected = 3 + $previous.Count + [int]($dir -eq $next -and $Installed -and $Iscc)
        if ($files.Count -ne $expected -or ($files.Name -like '*-file-*.zip') -or
            $v2.targets.Count -ne (3 + @(Get-ChildItem -LiteralPath "$dir/PDFium/licenses" -File).Count) -or
            ($v2.targets | Where-Object { $null -ne $_.archive -or !$_.PSObject.Properties['archive'] }) -or
            $v2.deltas.Count -ne $previous.Count) { throw "受管文件或精简附件数量不符：$dir" }
        $previous = @("$dir/package")
    }
    $legacy = (Get-Content -LiteralPath "$next/package/update.json" -Raw | ConvertFrom-Json).payload | ConvertFrom-Json
    if ($legacy.delta.from -ne '9998.0.0' -or $v2.deltas[0].archive.filename -ne 'AsakoView-v9998.0.0-to-v9999.0.0-win64.zip' -or
        $legacy.delta.archive.sha256 -ne $v2.deltas[0].archive.sha256) { throw '两份清单未共用上一版补丁' }
    if ($Installed) {
        cargo build --locked -p asakoview-update --features update-fixture --bin asakoview-maintenance --target-dir $build
        if ($LASTEXITCODE) { throw '维护助手编译失败' }
        Copy-Item -LiteralPath "$build/debug/asakoview-maintenance.exe" -Destination $old
        if ($Iscc) {
            & "$old/asako-view.exe" check-setup "$next/package"
            if ($LASTEXITCODE) { throw '安装版完整包损坏检测失败' }
        }
    }
    # 先检查跨版推荐方案，不启动升级；不带 ISCC 的安装版只能手动下载 ZIP。
    $fullPlan = if (!$Installed) { 'expect-portable' } elseif ($Iscc) { 'expect-setup' } else { 'expect-manual' }
    & "$old/asako-view.exe" $fullPlan "$next/package"
    if ($LASTEXITCODE) { throw '跨版未直接推荐完整包' }

    function Exercise([string] $Mode, [string] $Target, [string] $Expected) {
        $stageRoot = if ($Installed) { "$env:LOCALAPPDATA/AsakoView/updates" } else { $old }
        $prior = @(Get-ChildItem -LiteralPath $stageRoot -Directory -Filter '.asakoview-update-*' -Force -ErrorAction SilentlyContinue | ForEach-Object Name)
        & "$old/asako-view.exe" $Mode "$Target/package"
        if ($LASTEXITCODE) { throw "未能启动 $Mode 升级" }
        $limit = [DateTime]::UtcNow.AddSeconds(90)
        do {
            Start-Sleep -Milliseconds 160
            $stage = Get-ChildItem -LiteralPath $stageRoot -Directory -Filter '.asakoview-update-*' -Force | Where-Object { $_.Name -notin $prior } | Select-Object -First 1
            if ($stage -and (Test-Path -LiteralPath "$stage/update-error.txt")) { throw (Get-Content -LiteralPath "$stage/update-error.txt") }
            if ([DateTime]::UtcNow -gt $limit) { throw "未收到启动回执，检查 $old" }
        } until ($stage -and (Test-Path -LiteralPath "$stage/started"))
        if (($Mode -eq 'upgrade' -or !$Installed) -and !(Test-Path -LiteralPath "$old/$($stage.Name)/previous/asako-view.exe")) { throw '缺少原文件备份' }
        if ((Get-Content -LiteralPath "$old/new-started") -ne $Expected -or
            (Get-Item -LiteralPath "$old/asako-view.exe").VersionInfo.FileVersionRaw -ne [version]"$Expected.0" -or
            !(Test-Path -LiteralPath "$old/pdfium.dll") -or (Get-Content -LiteralPath "$old/fixture") -ne 'keep') { throw '启动、版本或用户文件保留失败' }
        Write-Host "$Mode → $Expected OK"
    }
    Exercise upgrade $mid '9998.0.0'
    # 这里本来可以打补丁。分别移走 DLL、许可文件，检查下载前报价，再恢复干净样本。
    foreach ($file in @('pdfium.dll', 'PDFium/LICENSE')) {
        Move-Item -LiteralPath "$old/$file" -Destination "$qa/held"
        try {
            & "$old/asako-view.exe" $fullPlan "$next/package"
            if ($LASTEXITCODE) { throw "缺少 $file 时未直接推荐完整包" }
        } finally {
            Move-Item -LiteralPath "$qa/held" -Destination "$old/$file"
        }
    }
    if (!$Installed -or $Iscc) {
        Remove-Item -LiteralPath "$old/pdfium.dll"
        Exercise full $next '9999.0.0'
    } else {
        Exercise upgrade $next '9999.0.0'
    }
    Write-Host "已验证双清单、相邻补丁、跨版与缺件回退、安装和回执：$qa"
} finally {
    $env:LOCALAPPDATA = $oldLocal
    $env:ASAKOVIEW_QA_ROOT = $oldRoot
    $rsa.Dispose()
    $env:ASAKOVIEW_UPDATE_KEY = $oldKey
    $env:ASAKOVIEW_QA_NEXT = $oldVariant
    Pop-Location
}
