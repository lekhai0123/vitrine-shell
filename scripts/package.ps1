# Builds the release packages into dist\:  Vitrine-<version>-setup.exe  and  Vitrine-<version>-portable.zip
# Usage (from the repository root):  powershell -ExecutionPolicy Bypass -File scripts\package.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root
if (Test-Path "$root\.toolchain\rust\bin") { . "$PSScriptRoot\env.ps1" }

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$ship = 'vitrine', 'menu-bar', 'dock', 'search', 'launchpad', 'vitrine-explorer', 'settings', 'overview'
$extra = 'LICENSE-MIT', 'LICENSE-APACHE'

cargo build --release --workspace --exclude setup
if ($LASTEXITCODE) { throw 'build failed' }

$dist = Join-Path $root 'dist'
Remove-Item $dist -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $dist | Out-Null

# Bundle for the installer: "VTP1", count, then (u16 name length, name, u32 size, bytes) per file.
$files = @($ship | ForEach-Object { Get-Item "target\release\$_.exe" }) + @($extra | ForEach-Object { Get-Item $_ })
$payload = Join-Path $dist 'payload.bin'
$out = [IO.File]::Create($payload)
$w = New-Object IO.BinaryWriter($out)
$w.Write([Text.Encoding]::ASCII.GetBytes('VTP1'))
$w.Write([uint32]$files.Count)
foreach ($f in $files) {
    $name = [Text.Encoding]::UTF8.GetBytes($f.Name)
    $w.Write([uint16]$name.Length); $w.Write($name)
    $bytes = [IO.File]::ReadAllBytes($f.FullName)
    $w.Write([uint32]$bytes.Length); $w.Write($bytes)
}
$w.Close()

$env:VITRINE_PAYLOAD = $payload
cargo build --release -p setup
if ($LASTEXITCODE) { throw 'setup build failed' }
Remove-Item Env:VITRINE_PAYLOAD
Copy-Item 'target\release\vitrine-setup.exe' "$dist\Vitrine-$version-setup.exe"
Remove-Item $payload

$stage = Join-Path $dist "Vitrine-$version"
New-Item -ItemType Directory $stage | Out-Null
$files | ForEach-Object { Copy-Item $_.FullName $stage }
Copy-Item README.md $stage
Compress-Archive -Path "$stage\*" -DestinationPath "$dist\Vitrine-$version-portable.zip"
Remove-Item $stage -Recurse -Force

Get-ChildItem $dist | ForEach-Object {
    '{0,-36} {1,8:N1} MiB  SHA-256 {2}' -f $_.Name, ($_.Length / 1MB), (Get-FileHash $_.FullName -Algorithm SHA256).Hash
}
