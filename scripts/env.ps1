# Dot-source: . .\scripts\env.ps1   (affects only this PowerShell session)
$root = Split-Path $PSScriptRoot -Parent
$env:PATH = "$root\.toolchain\rust\bin;$env:PATH"
$env:CARGO_HOME = "$root\.toolchain\cargo"
