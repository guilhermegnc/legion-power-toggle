# install.ps1
# Compila (se necessário), instala o Legion Power Toggle numa pasta estável e o inicia.
# O próprio app grava a entrada de início automático no Registro (via menu da bandeja
# ou automaticamente aqui), então não é preciso Tarefa Agendada nem atalho na pasta Startup.
#
# Uso:
#   .\install.ps1                 -> compila com cargo e instala
#   .\install.ps1 -PularBuild     -> usa um .exe já compilado em target\release

param(
    [switch]$PularBuild
)

$ErrorActionPreference = "Stop"

$pastaProjeto = $PSScriptRoot
$pastaDestino = Join-Path $env:LOCALAPPDATA "LegionPowerToggle"
$exeDestino   = Join-Path $pastaDestino "lpt.exe"

if (-not $PularBuild) {
    Write-Host "Compilando (release)..." -ForegroundColor Cyan
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Write-Host "cargo não foi encontrado. Instale o Rust em https://rustup.rs e rode este script de novo." -ForegroundColor Red
        exit 1
    }
    Push-Location $pastaProjeto
    cargo build --release
    Pop-Location
}

$exeOrigem = Join-Path $pastaProjeto "target\release\lpt.exe"
if (-not (Test-Path $exeOrigem)) {
    Write-Host "Não encontrei $exeOrigem — a build falhou ou -PularBuild foi usado sem um build existente." -ForegroundColor Red
    exit 1
}

New-Item -ItemType Directory -Force -Path $pastaDestino | Out-Null

# Encerra uma instância antiga antes de sobrescrever o .exe (senão o Windows bloqueia o arquivo).
# Checa os dois nomes pra cobrir quem está migrando do executável antigo (legion-power-toggle.exe) pro novo (lpt.exe).
Get-Process -Name "legion-power-toggle", "lpt" -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 300

# Remove o .exe antigo, se existir, pra não deixar as duas versões soltas na mesma pasta.
$exeAntigo = Join-Path $pastaDestino "legion-power-toggle.exe"
Remove-Item -Force -ErrorAction SilentlyContinue $exeAntigo

Copy-Item -Force $exeOrigem $exeDestino
Write-Host "Instalado em: $exeDestino" -ForegroundColor Green

# Registra o início automático (mesma chave que o app usa: HKCU\...\Run\LegionPowerToggle)
$run = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
New-ItemProperty -Path $run -Name "LegionPowerToggle" -Value "`"$exeDestino`"" -PropertyType String -Force | Out-Null
Write-Host "Início automático com o Windows: ativado." -ForegroundColor Green

Start-Process -FilePath $exeDestino
Write-Host ""
Write-Host "Pronto! Atalho padrão: Ctrl + Alt + P" -ForegroundColor Cyan
Write-Host "Clique com o botão direito no ícone da bandeja pra ver mais opções." -ForegroundColor Cyan
Write-Host "Configurações (atalho, caminho do llt): $env:APPDATA\LegionPowerToggle\config.txt" -ForegroundColor Cyan
