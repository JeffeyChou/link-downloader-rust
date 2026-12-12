$ErrorActionPreference = "Stop"
if (!$env:WIN_PFX -and !$env:WIN_PFX_PASSWORD) {
    Write-Host "No Authenticode certificate configured. Building unsigned."
    exit 0
}
if (!$env:WIN_PFX -or !$env:WIN_PFX_PASSWORD) { throw "Incomplete signing configuration" }
$tool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" |
    Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
$pfx = Join-Path $env:RUNNER_TEMP "bridge.pfx"
try {
    [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:WIN_PFX))
    $password = ConvertTo-SecureString $env:WIN_PFX_PASSWORD -AsPlainText -Force
    $cert = Import-PfxCertificate -FilePath $pfx -CertStoreLocation Cert:\CurrentUser\My -Password $password |
        Where-Object HasPrivateKey | Select-Object -First 1
    if (!$cert.Thumbprint) { throw "Missing signing identity" }
    & $tool sign /sha1 $cert.Thumbprint /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 source\target\release\dl.exe
    if ($LASTEXITCODE) { throw "Signing failed" }
    & $tool verify /pa source\target\release\dl.exe
    if ($LASTEXITCODE) { throw "Signature verification failed" }
    "WIN_THUMBPRINT=$($cert.Thumbprint)" >> $env:GITHUB_ENV
    "SIGNTOOL=$tool" >> $env:GITHUB_ENV
} finally {
    Remove-Item -LiteralPath $pfx -ErrorAction SilentlyContinue
}
