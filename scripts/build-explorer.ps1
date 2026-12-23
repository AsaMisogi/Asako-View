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
