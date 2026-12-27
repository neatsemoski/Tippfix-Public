# Baut Tippfix für Windows und richtet den Datenordner ein. Lädt nichts aus dem Internet.
# Aufruf in PowerShell, im Projektordner:   .\scripts\build-win.ps1
# Autostart beim Anmelden nur mit Zustimmung:   .\scripts\build-win.ps1 -Autostart
param([switch]$Autostart)
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
$Data = Join-Path $env:APPDATA "Tippfix"
$Prog = Join-Path $env:LOCALAPPDATA "Programs\Tippfix"

Write-Host "1/4 App bauen"
Push-Location (Join-Path $Root "app")
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "Bauen fehlgeschlagen (siehe Meldungen oben)." }
} finally {
    Pop-Location
}

Write-Host "2/4 Datenordner einrichten: $Data"
New-Item -ItemType Directory -Force -Path "$Data\data", "$Data\models", "$Data\llama" | Out-Null
foreach ($f in "de_DE_frami.aff", "de_DE_frami.dic", "en_US.aff", "en_US.dic", "en_GB.aff", "en_GB.dic", "vocab.tsv") {
    Copy-Item (Join-Path $Root "data\$f") "$Data\data\$f" -Force
}
# KI-Modelle nur kopieren, wenn sie fehlen oder anders groß sind (die Dateien sind mehrere GB groß)
$modelDir = Join-Path $Root "models"
if (Test-Path $modelDir) {
    Get-ChildItem $modelDir -Filter *.gguf | ForEach-Object {
        $dest = Join-Path "$Data\models" $_.Name
        if (-not (Test-Path $dest) -or (Get-Item $dest).Length -ne $_.Length) {
            Write-Host "   Modell kopieren: $($_.Name)"
            Copy-Item $_.FullName $dest -Force
        }
    }
}
if (-not (Test-Path "$Data\llama\llama-server.exe")) {
    Write-Warning "Das KI-Programm fehlt noch. Einmal ausführen:  .\scripts\setup-win-llama.ps1"
}
if (-not (Get-ChildItem "$Data\models" -Filter *.gguf -ErrorAction SilentlyContinue)) {
    Write-Warning "Es liegt noch kein KI-Modell in $Data\models (die Korrektur beim Tippen läuft trotzdem)."
}

Write-Host "3/4 App installieren: $Prog"
$running = @(Get-Process -Name Tippfix -ErrorAction SilentlyContinue) +
    @(Get-Process -Name llama-server -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$Data\*" })
if ($running.Count -gt 0) {
    $running | Stop-Process -Force -ErrorAction SilentlyContinue
    $running | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
}
New-Item -ItemType Directory -Force -Path $Prog | Out-Null
Copy-Item (Join-Path $Root "app\target\release\tippfix.exe") (Join-Path $Prog "Tippfix.exe") -Force

Write-Host "4/4 Autostart"
$Link = Join-Path ([Environment]::GetFolderPath("Startup")) "Tippfix.lnk"
if ($Autostart) {
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($Link)
    $shortcut.TargetPath = Join-Path $Prog "Tippfix.exe"
    $shortcut.Save()
    Write-Host "   Autostart eingerichtet: $Link"
} else {
    Write-Host "   kein Autostart (mit -Autostart einschalten, Datei löschen schaltet ihn wieder aus)"
}

Write-Host ""
Write-Host "Fertig. Starten:  & '$Prog\Tippfix.exe'"
