#Requires -Version 7.2
# 用发布者持有的 RSA 对象签名，不读取或序列化私钥。验签对象与打包器写出的 UTF-8 完全一致。
function Write-UpdateManifest([Security.Cryptography.RSA] $SigningKey, [string] $Directory) {
    $inputPath = Join-Path $Directory 'payload.json'
    $bytes = [IO.File]::ReadAllBytes($inputPath)
    $signature = $SigningKey.SignData($bytes, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $envelope = @{
        payload = [Text.Encoding]::UTF8.GetString($bytes)
        signature = [Convert]::ToHexString($signature)
    } | ConvertTo-Json -Compress
    $dest = Join-Path $Directory 'update.json'
    if (Test-Path -LiteralPath $dest) { throw '不能覆盖已有签名' }
    [IO.File]::WriteAllText($dest, $envelope, [Text.UTF8Encoding]::new($false))
    Remove-Item -LiteralPath $inputPath
}
