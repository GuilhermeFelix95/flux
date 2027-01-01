# Instala o .exe e confere o básico numa máquina Windows: app, daemon, canal da interface,
# projeto e terminal. Grava capturas e logs em dist/smoke. Use só em máquina descartável.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$out = New-Item dist/smoke -ItemType Directory -Force
$dir = "$env:LOCALAPPDATA\Programs\Flux"
$flux = "$dir\flux.exe"

function Shot($name) {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $image = New-Object System.Drawing.Bitmap $screen.Width, $screen.Height
    [System.Drawing.Graphics]::FromImage($image).CopyFromScreen(0, 0, 0, 0, $image.Size)
    $image.Save("$out/$name.png")
}
function Flux([string[]]$arguments) {
    $text = & $flux --json @arguments | Out-String
    if ($LASTEXITCODE -ne 0) { throw "flux $arguments falhou: $text" }
    Write-Host "flux $arguments => $text"
    $text | ConvertFrom-Json
}

Start-Process $Setup '/S' -Wait
foreach ($file in 'flux-app.exe', 'flux-daemon.exe', 'flux.exe') {
    if (-not (Test-Path "$dir\$file")) { throw "instalação sem $file" }
}

$app = Start-Process "$dir\flux-app.exe" -PassThru -RedirectStandardError "$out/app-err.log"
Start-Sleep 25
Shot 'primeiro-acesso'
if ($app.HasExited) { throw "o app fechou sozinho (código $($app.ExitCode))" }
$status = Flux daemon, status
if (-not $status.ui_channel) { throw 'o daemon não reconheceu o app como interface' }

$repo = New-Item "$env:TEMP\flux-smoke" -ItemType Directory -Force
git -C $repo init -q
git -C $repo -c user.name=smoke -c user.email=smoke@localhost commit -q --allow-empty -m inicial
Flux project, add, $repo.FullName | Out-Null
Flux run, --cwd, $repo.FullName, '--', cmd, /c, 'echo ok> feito.txt' | Out-Null
Start-Sleep 5
if (-not (Test-Path "$repo\feito.txt")) { throw 'o terminal não executou o comando' }
# Dentro do projeto: pasta certa no terminal e checkpoint pelo Git.
$workspace = (Flux ls).workspaces[0].id
Flux run, $workspace, '--', cmd, /c, 'cd> onde.txt' | Out-Null
Start-Sleep 5
$onde = Get-ChildItem $repo, $env:SystemRoot -Filter onde.txt -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $onde) { throw 'o terminal do projeto não gravou o arquivo' }
Write-Host "terminal do projeto em: $(Get-Content $onde.FullName)"
if ($onde.DirectoryName -ne $repo.FullName) { throw 'o terminal do projeto abriu na pasta errada' }
Flux checkpoint, $workspace | Out-Null
Flux diff, $workspace | Out-Null
Flux run, --cwd, $repo.FullName | Out-Null
Start-Sleep 5
Shot 'projeto'

# Fechar e reabrir: a nova janela precisa recuperar o canal privado.
Stop-Process -Id $app.Id -Force
Start-Sleep 3
$app = Start-Process "$dir\flux-app.exe" -PassThru
Start-Sleep 15
Shot 'reaberto'
$status = Flux daemon, status
if (-not $status.ui_channel) { throw 'a janela reaberta não recuperou o canal da interface' }
Stop-Process -Id $app.Id -Force
Flux daemon, stop | Out-Null
Write-Host 'teste de fumaça: ok'
