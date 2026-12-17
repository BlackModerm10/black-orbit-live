# Construye dist\blackorbit-instalar-<versión>.exe: el instalador con la app dentro.
# Uso (en la carpeta del proyecto, con Black Orbit Live cerrado): powershell -ExecutionPolicy Bypass -File scripts\empaquetar.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
cargo build -p app --release
if ($LASTEXITCODE) { throw 'no compiló la app (¿está abierta? ciérrala)' }
$env:MSA_APP_EXE = (Resolve-Path target\release\blackorbit.exe).Path
cargo build -p installer --release --features empaquetar
if ($LASTEXITCODE) { throw 'no compiló el instalador' }
New-Item -ItemType Directory -Force dist | Out-Null
$out = "dist\blackorbit-instalar-$version.exe"
Copy-Item -Force target\release\blackorbit-instalar.exe $out
Write-Host "Listo: $out ($([math]::Round((Get-Item $out).Length / 1MB, 1)) MB)"
