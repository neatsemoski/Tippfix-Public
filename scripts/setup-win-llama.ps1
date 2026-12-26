# Holt das KI-Programm (llama.cpp) für Windows von der offiziellen GitHub-Seite und prüft die Prüfsumme.
# Aufruf in PowerShell:   .\scripts\setup-win-llama.ps1            (Vulkan: für AMD- und Intel-Grafik)
#                         .\scripts\setup-win-llama.ps1 -Variant cpu   (nur Prozessor, falls Vulkan Probleme macht)
# Vor dem Herunterladen wird nachgefragt.
param([ValidateSet("vulkan", "cpu")][string]$Variant = "vulkan", [string]$Tag = "")
$ErrorActionPreference = "Stop"

$Data = Join-Path $env:APPDATA "Tippfix"
$Target = Join-Path $Data "llama"
$pattern = "^llama-.*-bin-win-$Variant-x64\.zip$"
$headers = @{ "User-Agent" = "tippfix-setup" }

Write-Host "Suche die Version auf github.com/ggml-org/llama.cpp ..."
if ($Tag) {
    $release = Invoke-RestMethod "https://api.github.com/repos/ggml-org/llama.cpp/releases/tags/$Tag" -Headers $headers
} else {
    # Die fertigen Windows-Pakete hängen an den Versionen b1234, nicht an "latest"
    # Klammern: Windows-PowerShell 5 gibt die Liste sonst als EIN Objekt weiter statt Eintrag für Eintrag
    $release = (Invoke-RestMethod "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=15" -Headers $headers) |
        ForEach-Object { $_ } | Where-Object { $_.assets | Where-Object { $_.name -match $pattern } } | Select-Object -First 1
}
if (-not $release) { throw "Keine Version mit einem Windows-$Variant-Paket gefunden." }
$asset = $release.assets | Where-Object { $_.name -match $pattern } | Select-Object -First 1
$sizeMb = [math]::Round($asset.size / 1MB, 1)
Write-Host ""
Write-Host "Version : $($release.tag_name)  ($($release.published_at))"
Write-Host "Datei   : $($asset.name)  ($sizeMb MB)"
Write-Host "Quelle  : $($asset.browser_download_url)"
Write-Host "Ziel    : $Target"
if ($asset.digest -notmatch "^sha256:") { throw "GitHub nennt keine SHA-256-Prüfsumme für diese Datei. Abbruch." }

$answer = Read-Host "Herunterladen und installieren? (j/n)"
if ($answer -notin @("j", "J", "y", "Y")) { Write-Host "Abgebrochen."; return }

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("tippfix-llama-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    $zip = Join-Path $tmp $asset.name
    Invoke-WebRequest $asset.browser_download_url -OutFile $zip -Headers $headers
    $want = $asset.digest.Substring(7).ToLower()
    $have = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
    if ($have -ne $want) { throw "Prüfsumme stimmt NICHT (erwartet $want, erhalten $have). Es wird nichts installiert." }
    Write-Host "Prüfsumme stimmt."

    Expand-Archive $zip -DestinationPath (Join-Path $tmp "x")
    $server = Get-ChildItem (Join-Path $tmp "x") -Recurse -Filter llama-server.exe | Select-Object -First 1
    if (-not $server) { throw "llama-server.exe ist nicht im Paket." }

    Get-Process -Name llama-server -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -like "$Target\*" } | Stop-Process -Force
    New-Item -ItemType Directory -Force -Path $Target | Out-Null
    Copy-Item (Join-Path $server.DirectoryName "*") $Target -Recurse -Force
    Write-Host "Installiert nach $Target"
} finally {
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
