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

$dist = Join-Path $root "dist"
New-Item -ItemType Directory -Path $dist -Force | Out-Null
$packageDir = Join-Path ([System.IO.Path]::GetTempPath()) ("ss-client-release-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $packageDir | Out-Null

try {
    Copy-Item -LiteralPath $binary -Destination $packageDir
    Copy-Item -LiteralPath (Join-Path $root "README.md") -Destination $packageDir
    Copy-Item -LiteralPath (Join-Path $root "LICENSE") -Destination $packageDir
    Copy-Item -LiteralPath (Join-Path $root "assets\OFL-NotoSansSC.txt") -Destination $packageDir

    $archive = Join-Path $dist "ss-client-$version-windows-x86_64.zip"
    Compress-Archive -Path (Join-Path $packageDir "*") -DestinationPath $archive -Force

    $hash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    $checksum = Join-Path $dist ((Split-Path -Leaf $archive) + ".sha256")
    $checksumLine = "{0}  {1}`n" -f $hash, (Split-Path -Leaf $archive)
    [System.IO.File]::WriteAllText($checksum, $checksumLine, [System.Text.Encoding]::ASCII)

    Write-Output "Package:  $archive"
    Write-Output "Checksum: $checksum"
}
finally {
    Remove-Item -LiteralPath $packageDir -Recurse -Force
}
