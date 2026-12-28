# Windows 11 treats multiple verbs in one package as a single flyout.
# Each package has one command and an independent display name. Both use the same DLL.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Source,
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [ValidatePattern('^[0-9A-Fa-f]{40}$')][string]$ShellCertificate,
    [string]$CodeSignTimestampUrl = 'http://timestamp.digicert.com'
)
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot '..'
$template = Get-Content -LiteralPath "$root/crates/asakoview-shell/AppxManifest.xml.in" -Raw -Encoding UTF8
$publisher = 'CN=AsakoView'
if ($ShellCertificate) {
    # Windows 用证书主题匹配包发布者，两个动作必须写入同一身份。
    . "$PSScriptRoot/code-sign.ps1"
    $signer = New-CodeSigner -Fingerprint $ShellCertificate -TimestampUrl $CodeSignTimestampUrl
    $publisher = [Security.SecurityElement]::Escape($signer.Certificate.Subject)
    $makeAppx = Find-SdkTool 'makeappx'
}
# 资源管理器的 COM 宿主可以比阅读器活得更久。新包指向同目录新文件，
# 不抢写正在使用的 DLL；外部位置始终与 asako-view.exe 同级。
Copy-Item -LiteralPath "$Source/asakoview_shell.dll" -Destination "$Source/asakoview_shell-$Version.dll"
foreach ($action in 'Edit','Batch') {
    $clsid = if ($action -eq 'Edit') { '4A019FB3-53EC-4BCD-B036-B954B17767AD' } else { 'C34DC277-FFB8-4818-9DB8-EEFB798B5179' }
    $sub = (New-Item -Path "$Source/Explorer/$action" -ItemType Directory -Force).FullName
    $manifest = $template.Replace('@VERSION@', $Version).Replace('@ACTION@', $action).Replace('@CLSID@', $clsid).Replace('@PUBLISHER@', $publisher)
    Set-Content -LiteralPath "$sub/AppxManifest.xml" -Value $manifest -Encoding utf8
    Copy-Item -LiteralPath "$root/assets/icon.png" -Destination "$sub/AsakoView.png"
    if ($ShellCertificate) {
        $msix = "$Source/Explorer/$action.msix"
        & $makeAppx pack /o /nv /d $sub /p $msix
        if ($LASTEXITCODE) { throw "MakeAppx failed: $action" }
        Invoke-CodeSign $signer $msix
        Move-Item -LiteralPath $msix -Destination "$sub/AsakoView.msix"
    }
}
