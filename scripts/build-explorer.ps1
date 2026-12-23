# Windows 11 treats multiple verbs in one package as a single flyout.
# Each package has one command and an independent display name. Both use the same DLL.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Source,
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [ValidatePattern('^[0-9A-Fa-f]{40}$')][string]$ShellCertificate
)
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot '..'
$template = Get-Content -LiteralPath "$root/crates/asakoview-shell/AppxManifest.xml.in" -Raw -Encoding UTF8
$publisher = 'CN=AsakoView'
if ($ShellCertificate) {
    # Use a trusted Windows code signing identity, not the application's update key.
    $cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$ShellCertificate"
    $publisher = [Security.SecurityElement]::Escape($cert.Subject)
    $sdk = Get-Item "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" |
        Sort-Object { [Version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
    if (!$sdk) { throw 'Install the Windows SDK to build the signed Explorer packages.' }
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
        & $sdk.FullName pack /o /nv /d $sub /p $msix
        if ($LASTEXITCODE) { throw "MakeAppx failed: $action" }
        & "$($sdk.DirectoryName)\signtool.exe" sign /fd SHA256 /sha1 $ShellCertificate $msix
        if ($LASTEXITCODE) { throw "SignTool failed: $action" }
        & "$($sdk.DirectoryName)\signtool.exe" verify /pa $msix
        if ($LASTEXITCODE) { throw "Untrusted Explorer package: $action" }
        Move-Item -LiteralPath $msix -Destination "$sub/AsakoView.msix"
    }
}
