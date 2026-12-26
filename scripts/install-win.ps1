# Richtet alles ein, was Tippfix zum Bauen auf Windows braucht, und baut es dann.
# Jede Installation wird vorher erklärt und braucht dein "j". Es geht nichts vom PC hinaus, es wird nur heruntergeladen.
#   - Visual Studio Build Tools (nur C++-Linker und Windows-SDK), Signatur wird geprüft
#   - Rust (rustup), SHA-256-Prüfsumme wird geprüft
# Aufruf in PowerShell, im Projektordner:   .\scripts\install-win.ps1
# Ohne Rückfragen (nur wenn du die Schritte kennst):   .\scripts\install-win.ps1 -Ja
param([switch]$Ja)
$ErrorActionPreference = "Stop"

function Frage($text) {
    if ($Ja) { return $true }
    $antwort = Read-Host "$text (j/n)"
    return $antwort -match '^(j|ja|y|yes)$'
}

$ProgressPreference = "SilentlyContinue" # der Fortschrittsbalken macht Invoke-WebRequest sehr langsam
$dl = Join-Path $env:TEMP "tippfix-dl"
New-Item -ItemType Directory -Force -Path $dl | Out-Null

# --- 1/5 Visual Studio Build Tools ---------------------------------------------------------
Write-Host "1/5 Linker von Microsoft (Visual Studio Build Tools)"
$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
$haveVs = $false
if (Test-Path $vswhere) {
    $found = & $vswhere -all -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($found) { $haveVs = $true }
}
if ($haveVs) {
    Write-Host "   schon vorhanden: $found"
} else {
    Write-Host "   Fehlt. Quelle: https://aka.ms/vs/17/release/vs_BuildTools.exe (Microsoft), ca. 3-4 GB, braucht Administrator-Bestätigung."
    if (-not (Frage "   Jetzt installieren?")) { throw "Ohne die Build Tools kann Rust unter Windows nicht bauen." }
    $vs = Join-Path $dl "vs_BuildTools.exe"
    Invoke-WebRequest "https://aka.ms/vs/17/release/vs_BuildTools.exe" -OutFile $vs
    $sig = Get-AuthenticodeSignature $vs
    if ($sig.Status -ne "Valid" -or $sig.SignerCertificate.Subject -notmatch "Microsoft Corporation") {
        throw "Die Signatur der Datei ist nicht von Microsoft ($($sig.Status)). Abbruch."
    }
    Write-Host "   Signatur von Microsoft ist gültig. Installation läuft, das dauert ..."
    $p = Start-Process $vs -Wait -PassThru -ArgumentList @(
        "--passive", "--wait", "--norestart",
        "--add", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
        "--add", "Microsoft.VisualStudio.Component.Windows11SDK.22621")
    if ($p.ExitCode -ne 0 -and $p.ExitCode -ne 3010) { throw "Installation der Build Tools meldet Fehlercode $($p.ExitCode)." }
    if ($p.ExitCode -eq 3010) { Write-Warning "Windows empfiehlt einen Neustart. Wenn das Bauen später scheitert: neu starten und das Skript wiederholen." }
}

# --- 2/5 Rust -------------------------------------------------------------------------------
Write-Host "2/5 Rust"
$cargoDir = Join-Path $env:USERPROFILE ".cargo\bin"
$cargo = Join-Path $cargoDir "cargo.exe"
if (Test-Path $cargo) {
    Write-Host "   schon vorhanden: $(& $cargo --version)"
} else {
    Write-Host "   Fehlt. Quelle: https://static.rust-lang.org (Rust-Projekt), ca. 1,5 GB."
    if (-not (Frage "   Jetzt installieren?")) { throw "Ohne Rust kann Tippfix nicht gebaut werden." }
    $url = "https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe"
    $exe = Join-Path $dl "rustup-init.exe"
    Invoke-WebRequest $url -OutFile $exe
    Invoke-WebRequest "$url.sha256" -OutFile "$exe.sha256"
    $erwartet = ((Get-Content "$exe.sha256" -Raw) -split '\s+')[0].Trim().ToLower()
    $echt = (Get-FileHash $exe -Algorithm SHA256).Hash.ToLower()
    if ($erwartet -ne $echt) { throw "Prüfsumme von Rust stimmt nicht (erwartet $erwartet, berechnet $echt). Abbruch." }
    Write-Host "   Prüfsumme stimmt."
    & $exe -y --default-toolchain stable --profile minimal
    if ($LASTEXITCODE -ne 0) { throw "Installation von Rust meldet Fehlercode $LASTEXITCODE." }
}
$env:Path = "$cargoDir;$env:Path"

# --- 3/5 Bauen ------------------------------------------------------------------------------
Write-Host "3/5 Tippfix bauen und installieren (ohne Autostart)"
& (Join-Path $PSScriptRoot "build-win.ps1")

# --- 4/5 KI-Programm ------------------------------------------------------------------------
$Data = Join-Path $env:APPDATA "Tippfix"
Write-Host "4/5 KI-Programm (llama.cpp)"
if (Test-Path (Join-Path $Data "llama\llama-server.exe")) {
    Write-Host "   schon vorhanden"
} else {
    # fragt selbst nach und prüft die SHA-256-Prüfsumme von GitHub
    & (Join-Path $PSScriptRoot "setup-win-llama.ps1")
}

# --- 5/5 KI-Modell --------------------------------------------------------------------------
# Kleines Modell (Gemma 4 E2B, Q4_0) direkt von Google auf Hugging Face. Die Prüfsumme stammt von der
# Datei, die auf dem Mac läuft. Nur wenn sie exakt stimmt, wird das Modell benutzt.
Write-Host "5/5 KI-Modell"
$modelUrl = "https://huggingface.co/google/gemma-4-E2B-it-qat-q4_0-gguf/resolve/main/gemma-4-E2B_q4_0-it.gguf"
$modelSha = "fa401b55b07ee70a54c6dae3903c783a6e65064312529ea57175cb5f8dec6634"
$modelSize = 3349516256
$modelDir = Join-Path $Data "models"
$model = Join-Path $modelDir "gemma-4-e2b-it-q4_0.gguf"
New-Item -ItemType Directory -Force -Path $modelDir | Out-Null
if ((Test-Path $model) -and (Get-Item $model).Length -eq $modelSize) {
    Write-Host "   schon vorhanden"
} else {
    Write-Host "   Quelle: $modelUrl"
    Write-Host "   Größe : 3,3 GB. Das Herunterladen dauert je nach Leitung einige Minuten."
    if (Frage "   Jetzt herunterladen?") {
        $part = Join-Path $dl "modell.part"
        # curl.exe gehört zu Windows 11, ist schneller als Invoke-WebRequest und kann abgebrochene Downloads fortsetzen
        & curl.exe -L --fail -C - -o $part $modelUrl
        if ($LASTEXITCODE -ne 0) { throw "Download abgebrochen (curl Fehlercode $LASTEXITCODE). Skript einfach noch einmal starten, es macht weiter." }
        Write-Host "   Prüfsumme wird berechnet ..."
        $echt = (Get-FileHash $part -Algorithm SHA256).Hash.ToLower()
        if ($echt -ne $modelSha) {
            Remove-Item $part -Force
            throw "Prüfsumme des Modells stimmt NICHT (erwartet $modelSha, berechnet $echt). Datei gelöscht, nichts installiert."
        }
        Move-Item $part $model -Force
        Write-Host "   Prüfsumme stimmt, Modell installiert."
    } else {
        Write-Host "   übersprungen (die Wortkorrektur läuft trotzdem)"
    }
}

# --- Starten --------------------------------------------------------------------------------
$prog = Join-Path $env:LOCALAPPDATA "Programs\Tippfix\Tippfix.exe"
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
Write-Host ""
if ($admin) {
    Write-Host "Fertig. Dieses Fenster läuft als Administrator, darum startet Tippfix hier NICHT."
    Write-Host "Starte es aus einer normalen PowerShell:  & '$prog'"
} else {
    Start-Process $prog
    Write-Host "Fertig. Tippfix ist gestartet (Symbol unten rechts in der Taskleiste)."
}
