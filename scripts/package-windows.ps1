param(
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $root

$metadataJson = cargo metadata --locked --no-deps --format-version 1
if ($LASTEXITCODE -ne 0) {
    throw "cargo metadata failed"
}
$metadata = $metadataJson | ConvertFrom-Json
$package = $metadata.packages | Where-Object { $_.name -eq "ss-client" } | Select-Object -First 1
if ($null -eq $package) {
    throw "Could not find the ss-client package version"
}

$version = $package.version
if ($env:GITHUB_REF_NAME -and $env:GITHUB_REF_NAME -ne "v$version") {
    throw "Release tag must match the workspace version: v$version"
}

if (-not $SkipBuild) {
    cargo build --locked --release -p ss-client
    if ($LASTEXITCODE -ne 0) {
        throw "Release build failed"
    }
}

$binary = Join-Path $root "target\release\ss-client.exe"
if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
    throw "Release executable not found: $binary"
}

# dist 仅保留本次产出的可执行文件及其校验文件
$dist = Join-Path $root "dist"
if (Test-Path -LiteralPath $dist) {
    Remove-Item -LiteralPath $dist -Recurse -Force
}
New-Item -ItemType Directory -Path $dist | Out-Null

$executable = Join-Path $dist "ss-client-$version-windows-x86_64.exe"
Copy-Item -LiteralPath $binary -Destination $executable

$hash = (Get-FileHash -LiteralPath $executable -Algorithm SHA256).Hash.ToLowerInvariant()
$checksum = "$executable.sha256"
$checksumLine = "{0}  {1}`n" -f $hash, (Split-Path -Leaf $executable)
[System.IO.File]::WriteAllText($checksum, $checksumLine, [System.Text.Encoding]::ASCII)

Write-Output "Executable: $executable"
Write-Output "Checksum:   $checksum"
