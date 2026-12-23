# 使用实际文件清单和安装前检查。不要把测试包指向用户的安装目录：
# 无提权、无快捷方式、无系统注册或关联操作，所有文件都在独立沙箱内。
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Iscc,
    [Parameter(Mandatory)][string]$Source,
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version
)
$ErrorActionPreference = 'Stop'
$Iscc = (Resolve-Path -LiteralPath $Iscc).Path
$Source = (Resolve-Path -LiteralPath $Source).Path
$script = Get-Content -LiteralPath "$PSScriptRoot/AsakoView.iss" -Raw -Encoding utf8
if ($script -match '(?i)\b(restartreplace|uninsrestartdelete)\b') { throw '不允许在下次开机替换或删除文件' }
foreach ($key in 'CloseApplications','RestartApplications','AlwaysRestart','RestartIfNeededByRun') {
    if ($script -notmatch "(?m)^$key=no\r?$") { throw "安装器应禁用 $key" }
}
function Section([string]$Name) {
    $part = [regex]::Match($script,"(?ms)^\[$Name\].*?(?=^\[)")
    if (!$part.Success) { throw "无法读取安装脚本 [$Name]" }
    $part.Value
}

$root = (New-Item -ItemType Directory -Force -Path "$PSScriptRoot/../target").FullName
$work = (New-Item -ItemType Directory -Path "$root/setup-test-$([guid]::NewGuid().ToString('N'))").FullName
$app = "$work/Installed"
$iss = @"
[Setup]
AppId=AsakoView.IsolatedTest
AppName=AsakoView Test
AppVersion=$Version
DefaultDirName={src}\Installed
PrivilegesRequired=lowest
CreateUninstallRegKey=no
UsePreviousAppDir=no
OutputDir={#Output}
OutputBaseFilename=Isolated
Compression=zip/1
CloseApplications=no
RestartApplications=no
AlwaysRestart=no
RestartIfNeededByRun=no
$(Section 'Languages')
$(Section 'CustomMessages')
$(Section 'Files')
[Code]
#include "$PSScriptRoot\installer-lifecycle.iss"
"@
Set-Content -LiteralPath "$work/test.iss" -Value $iss -Encoding utf8
& $Iscc /Q "/DVersion=$Version" "/DSource=$Source" "/DOutput=$work" "$work/test.iss"
if ($LASTEXITCODE) { throw "测试安装包编译失败：$work" }

function Install([string]$Name, [string]$Locked = '', [int]$Expected = 0) {
    $handle = $null
    $log = "$work/$Name.log"
    try {
        if ($Locked) { $handle = [IO.File]::Open("$app/$Locked", 'Open', 'Read', 'Read') }
        $p = Start-Process -FilePath "$work/Isolated.exe" -WindowStyle Hidden -Wait -PassThru -ArgumentList @(
            '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/RESTARTEXITCODE=23',('/LOG="{0}"' -f $log))
    } finally {
        if ($handle) { $handle.Dispose() }
    }
    # 7 表示写入前安全中止；23 会暴露被 /NORESTART 隐藏的重启请求。
    $output = Get-Content -LiteralPath $log -Raw -Encoding utf8
    if ($p.ExitCode -ne $Expected -or $output.Contains('Need to restart Windows? Yes') -or
        ($Expected -eq 7 -and (!$output.Contains('AsakoView: cannot replace') -or $output.Contains('Installing the file.')))) {
        throw "$Name 退出码 $($p.ExitCode)，详见 $log"
    }
    Write-Host "$Name OK"
}
Install 'fresh'
foreach ($file in 'asako-view.exe','pdfium.dll','asakoview-maintenance.exe') {
    Install "busy-$file" $file 7
}
Install 'released'
if ([Environment]::OSVersion.Version.Build -ge 22000) {
    $dll = "asakoview_shell-$Version.dll"
    Copy-Item -LiteralPath "$app/$dll" -Destination "$app/asakoview_shell.dll"
    Install 'legacy-shell' 'asakoview_shell.dll'
    Install 'same-shell' $dll
    # 同名但不一致的组件必须先释放才能修复，不能静默跳过。
    [IO.File]::AppendAllText("$app/$dll",'test')
    Install 'different-shell' $dll 7
    Install 'repair'
    if ((Get-Item -LiteralPath "$app/$dll").Length -ne (Get-Item -LiteralPath "$Source/$dll").Length) {
        throw '修复安装未替换测试组件'
    }
}
Write-Host "安装测试记录与隔离样本：$work"
