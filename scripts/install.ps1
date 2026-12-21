# Builds the release exe and installs it for the current user.
#
#   pwsh scripts/install.ps1              install, or update to the current code
#   pwsh scripts/install.ps1 -NoBuild     install the exe already in target\release
#   pwsh scripts/install.ps1 -Open        open the window afterwards, not minimized
#   pwsh scripts/install.ps1 -Uninstall   remove the app, shortcut and login item
#
# Installs to %LOCALAPPDATA%\Programs\Pomodoro, adds a Start menu shortcut, and
# starts the app once so it registers itself to start at login (when the
# "Start at login" setting is on). Settings and stats in %APPDATA%\pomodoro are
# kept across updates and uninstalls.
param([switch]$NoBuild, [switch]$Uninstall, [switch]$Open)
$ErrorActionPreference = 'Stop'

$root     = Split-Path $PSScriptRoot -Parent
$dir      = Join-Path $env:LOCALAPPDATA 'Programs\Pomodoro'
$exe      = Join-Path $dir 'pomodoro.exe'
$shortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Pomodoro.lnk'
$runKey   = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'

# Stop only the installed copy; a dev build running from target\ is left alone.
function Stop-Installed {
    $running = Get-Process pomodoro -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }
    if ($running) {
        $running | Stop-Process
        $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
        return $true
    }
    return $false
}

if ($Uninstall) {
    Stop-Installed | Out-Null
    Remove-ItemProperty $runKey -Name Pomodoro -ErrorAction SilentlyContinue
    if (Test-Path $shortcut) { Remove-Item $shortcut }
    if (Test-Path $dir) { Remove-Item $dir -Recurse }
    "Uninstalled. Settings and stats are still in $env:APPDATA\pomodoro."
    return
}

if (-not $NoBuild) {
    Push-Location $root
    try {
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    } finally { Pop-Location }
}
$built = Join-Path $root 'target\release\pomodoro.exe'
if (-not (Test-Path $built)) { throw "No build at $built. Run without -NoBuild." }

$wasRunning = Stop-Installed
New-Item -ItemType Directory -Force $dir | Out-Null
# Windows (or antivirus) can hold the old exe for a moment after the process
# exits, so retry the copy for a few seconds before giving up.
for ($i = 1; ; $i++) {
    try { Copy-Item $built $exe -Force; break }
    catch { if ($i -ge 20) { throw }; Start-Sleep -Milliseconds 500 }
}

# The rain recording sits next to the exe, unmodified and with its notice.
# It is not in git (personal use only), so fetch it when it's missing.
$music = Join-Path $root 'assets\music\rainymood.mp3'
if (-not (Test-Path $music)) {
    try { Invoke-WebRequest https://media.rainymood.com/0.mp3 -OutFile "$music.part"; Move-Item "$music.part" $music }
    catch { Write-Warning "Couldn't download the rain audio; the music button will be hidden. $_" }
}
if (Test-Path $music) {
    Copy-Item $music, (Join-Path $root 'assets\music\NOTICE.txt') $dir -Force
}

$shell = New-Object -ComObject WScript.Shell
$lnk = $shell.CreateShortcut($shortcut)
$lnk.TargetPath = $exe
$lnk.WorkingDirectory = $dir
$lnk.Description = 'Pomodoro timer'
$lnk.Save()

# The app writes its own login item on launch, pointing at this copy. If it
# was running before the update it comes back normally; otherwise it starts
# minimized, the same way it would at sign-in.
if ($wasRunning -or $Open) { Start-Process $exe } else { Start-Process $exe -ArgumentList '--minimized' }
Start-Sleep 2

$login = (Get-ItemProperty $runKey -Name Pomodoro -ErrorAction SilentlyContinue).Pomodoro
"Installed $exe"
"Start menu: Pomodoro"
if ($login) { "Starts at login: $login" } else { "Start at login is off (turn it on in Settings)." }
