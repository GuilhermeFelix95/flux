# Gera dist/flux-ade_<versão>_x64-setup.exe (instalador por usuário, sem administrador).
# Requer Windows, Rust e NSIS (makensis). Não publica nada.
param([switch]$NoBuild)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = Resolve-Path "$PSScriptRoot/../.."
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"$').Matches[0].Groups[1].Value
if (-not $NoBuild) {
    cargo build --release --locked -p flux-app -p flux-daemon -p flux-cli
}
$stage = Join-Path $root 'dist/windows'
Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
New-Item $stage -ItemType Directory | Out-Null
foreach ($name in 'flux-app', 'flux-daemon', 'flux') {
    Copy-Item "target/release/$name.exe" $stage
}
Copy-Item THIRD_PARTY_NOTICES.md, LICENSE $stage -ErrorAction SilentlyContinue
# Runtime do Visual C++ ao lado dos executáveis: máquina limpa pode não ter.
foreach ($dll in 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll', 'vcomp140.dll') {
    Copy-Item "$env:SystemRoot/System32/$dll" $stage
}

# ICO com o PNG de 256 px embutido.
$png = [IO.File]::ReadAllBytes("$root/crates/flux-app/assets/brand/flux-256.png")
$header = [byte[]](0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 1, 0, 32, 0)
$ico = $header + [BitConverter]::GetBytes([uint32]$png.Length) + [BitConverter]::GetBytes([uint32]22) + $png
[IO.File]::WriteAllBytes("$stage/flux.ico", [byte[]]$ico)

$setup = Join-Path $root "dist/flux-ade_${version}_x64-setup.exe"
$makensis = (Get-Command makensis -ErrorAction SilentlyContinue).Source
if (-not $makensis) { $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe" }
& $makensis "/DVERSION=$version" "/DSTAGE=$stage" "/DOUTFILE=$setup" packaging/windows/flux.nsi
$hash = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
"$hash  $(Split-Path $setup -Leaf)" | Set-Content "$setup.sha256" -Encoding ascii
Write-Host $setup
