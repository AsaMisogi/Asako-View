#Requires -Version 7.2
# 发布脚本和 Inno 的独立回调共用这一条签名、校验路径。只接收文件名，不执行拼接的脚本。
param([string] $InnoFile)
$ErrorActionPreference = 'Stop'

function Find-SdkTool([string] $Name) {
    $kits = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10 -ErrorAction Ignore).KitsRoot10
    if (!$kits) { $kits = "${env:ProgramFiles(x86)}\Windows Kits\10" }
    $tool = Get-Item "$kits\bin\*\x64\$Name.exe" -ErrorAction Ignore |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
    if (!$tool) { throw "Windows SDK 中未找到 x64\$Name.exe" }
    $tool.FullName
}

function Get-CodeCertificate([string] $Fingerprint) {
    $cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$Fingerprint"
    # 在交给本机或硬件密钥提供程序前，先核对代码签名用途和系统信任链。
    $chain = [Security.Cryptography.X509Certificates.X509Chain]::new()
    try {
        $null = $chain.ChainPolicy.ApplicationPolicy.Add([Security.Cryptography.Oid]::new('1.3.6.1.5.5.7.3.3'))
        if (!$cert.HasPrivateKey -or $cert.Subject -eq $cert.Issuer -or !$chain.Build($cert) -or $chain.ChainElements.Count -lt 2) {
            throw '请选择具有私钥、有效且受信任的代码签名证书'
        }
        $cert
    } finally { $chain.Dispose() }
}

function New-CodeSigner([string] $Fingerprint, [string] $Command, [string] $TimestampUrl) {
    if ($Fingerprint -and $Command) { throw 'CodeSignCertificate 与 CodeSignCommand 只能指定其一' }
    if ($TimestampUrl -notmatch '^https?://[^\s"]+$' -or ![uri]::IsWellFormedUriString($TimestampUrl, 'Absolute')) {
        throw '请指定有效的 RFC 3161 时间戳服务地址'
    }
    $plan = @{ Tool = Find-SdkTool 'signtool'; Timestamp = $TimestampUrl }
    if ($Fingerprint) {
        $plan.Certificate = Get-CodeCertificate $Fingerprint
    } else {
        # 只启动一个程序。模板中的 $f、$t 分别代表单个文件和时间戳 URL；不经 shell 二次展开。
        if ($Command -cnotmatch '^\s*(?:"([^"]+)"|(\S+))\s+(.+)$' -or !$Matches[3].Contains('$f')) {
            throw 'CodeSignCommand 应为可执行程序及包含 $f 的参数模板'
        }
        $exe = $Matches[1] ?? $Matches[2]
        $plan.Arguments = $Matches[3].Replace('"$f"', '$f').Replace('"$t"', '$t')
        $plan.Program = (Get-Command -Name $exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
    }
    $plan
}

function Assert-CodeSignature($Signer, [string] $Path) {
    # /tw 缺少时间戳时返回警告码 2，也必须阻止打包。/all 覆盖嵌套签名。
    & $Signer.Tool verify /pa /all /tw $Path
    if ($LASTEXITCODE -ne 0) { throw "代码签名或时间戳验证失败：$Path" }
    if (!$Signer.Program) { return }

    # 外部程序自己选择算法。信任由 SignTool 判断；另读 PE 主签名，拒绝旧摘要或非 RFC 3161 时间戳。
    $stream = [IO.File]::OpenRead($Path)
    try {
        $pe = [Reflection.PortableExecutable.PEReader]::new($stream)
        $table = $pe.PEHeaders.PEHeader.CertificateTableDirectory
        # 证书表使用文件偏移，WIN_CERTIFICATE 的前 8 字节是长度、版本和类型。
        $stream.Position = $table.RelativeVirtualAddress
        $reader = [IO.BinaryReader]::new($stream)
        $length = $reader.ReadInt32()
        if ($length -le 8 -or $length -gt $table.Size) { throw "无效的 PE 证书表：$Path" }
        $stream.Position += 4
        $cms = [Security.Cryptography.Pkcs.SignedCms]::new()
        $cms.Decode($reader.ReadBytes($length - 8))
        $primary = $cms.SignerInfos[0]
        $stamp = $primary.UnsignedAttributes | Where-Object { $_.Oid.Value -eq '1.3.6.1.4.1.311.3.3.1' } | Select-Object -First 1
        $sha256 = '2.16.840.1.101.3.4.2.1'
        $token = $null
        $consumed = 0
        if ($primary.DigestAlgorithm.Value -ne $sha256 -or !$stamp -or
            ![Security.Cryptography.Pkcs.Rfc3161TimestampToken]::TryDecode(
                [ReadOnlyMemory[byte]]::new($stamp.Values[0].RawData), [ref]$token, [ref]$consumed) -or
            $token.TokenInfo.HashAlgorithmId.Value -ne $sha256) {
            throw "外部签名需要 SHA-256 和 RFC 3161 SHA-256 时间戳：$Path"
        }
    } finally {
        if ($pe) { $pe.Dispose() }
        $stream.Dispose()
    }
}

function Invoke-CodeSign($Signer, [string] $Path) {
    $file = (Get-Item -LiteralPath $Path).FullName
    if ($Signer.Certificate) {
        & $Signer.Tool sign /s My /sha1 $Signer.Certificate.Thumbprint /fd SHA256 /tr $Signer.Timestamp /td SHA256 $file
        if ($LASTEXITCODE -ne 0) { throw "代码签名失败：$file" }
    } else {
        $start = [Diagnostics.ProcessStartInfo]::new($Signer.Program)
        $start.UseShellExecute = $false
        $start.Arguments = $Signer.Arguments.Replace('$t', '"' + $Signer.Timestamp + '"').Replace('$f', '"' + $file + '"')
        $process = [Diagnostics.Process]::Start($start)
        try {
            $process.WaitForExit()
            if ($process.ExitCode -ne 0) { throw "外部代码签名失败：$file" }
        } finally { $process.Dispose() }
    }
    Assert-CodeSignature $Signer $file
}

if ($InnoFile) {
    # Inno 在嵌入卸载器之前调用，再对最终 Setup 调用。参数只在本次编译的进程树里传递。
    $options = $env:ASAKOVIEW_INNO_SIGN | ConvertFrom-Json -AsHashtable
    Invoke-CodeSign (New-CodeSigner @options) $InnoFile
}
