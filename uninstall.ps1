# uninstall.ps1 — remove o Legion Power Toggle por completo.

$pastaDestino = Join-Path $env:LOCALAPPDATA "LegionPowerToggle"
$pastaConfig  = Join-Path $env:APPDATA "LegionPowerToggle"

Get-Process -Name "legion-power-toggle", "lpt" -ErrorAction SilentlyContinue | Stop-Process -Force

Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" `
    -Name "LegionPowerToggle" -ErrorAction SilentlyContinue

Remove-Item -Recurse -Force $pastaDestino -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $pastaConfig -ErrorAction SilentlyContinue

Write-Host "Legion Power Toggle removido." -ForegroundColor Green
