param(
    [int]$RestartDelay = 10,
    [int]$MaxCrashes = 5,
    [int]$CrashWindowMinutes = 10,
    [switch]$NoRestart,
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$ServerArguments
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$Exe = Join-Path $Root 'zerqon.exe'
Set-Location -LiteralPath $Root

function Set-Title($text) { $Host.UI.RawUI.WindowTitle = "Zerqon — $text" }
function Write-Launcher($text, $color = 'DarkCyan') {
    Write-Host ("[launcher {0:HH:mm:ss}] {1}" -f (Get-Date), $text) -ForegroundColor $color
}

if (-not (Test-Path -LiteralPath $Exe)) {
    Write-Launcher "не найден $Exe — переустановите сервер" Red
    Read-Host 'Нажмите Enter, чтобы закрыть' | Out-Null
    exit 1
}

& $Exe --init --directory $Root | Out-Null

$eula = Join-Path $Root 'eula.txt'
if (-not ((Get-Content -LiteralPath $eula -Raw -ErrorAction SilentlyContinue) -match '(?m)^\s*eula\s*=\s*true\s*$')) {
    Write-Host "Перед запуском примите EULA Minecraft: https://aka.ms/MinecraftEULA" -ForegroundColor White
    $reply = Read-Host 'Принимаете? (да/нет)'
    if ($reply -notmatch '^(да|д|yes|y)$') { exit 1 }
    [IO.File]::WriteAllText($eula, "eula=true`n", (New-Object Text.UTF8Encoding $false))
}

$crashes = New-Object System.Collections.Generic.List[datetime]
while ($true) {
    Set-Title 'работает'
    Write-Launcher 'запуск сервера'
    $started = Get-Date
    & $Exe --directory $Root @ServerArguments
    $code = $LASTEXITCODE
    if ($code -eq 0) {
        Set-Title 'остановлен'
        Write-Launcher 'сервер остановлен' Green
        break
    }
    $now = Get-Date
    $crashes.Add($now)
    $crashes.RemoveAll({ param($time) ($now - $time).TotalMinutes -gt $CrashWindowMinutes }) | Out-Null
    Set-Title 'упал'
    Write-Launcher ("сервер завершился с кодом {0} после {1:N0} с работы" -f $code, ($now - $started).TotalSeconds) Red
    if ($NoRestart) { break }
    if ($crashes.Count -ge $MaxCrashes) {
        Write-Launcher "$MaxCrashes падений за $CrashWindowMinutes минут — автоперезапуск отключён. Смотрите logs\latest.log" Red
        break
    }
    Write-Launcher "перезапуск через $RestartDelay с, любая клавиша — отмена" Yellow
    $cancelled = $false
    for ($i = 0; $i -lt $RestartDelay * 10; $i++) {
        if ([Console]::KeyAvailable) {
            [Console]::ReadKey($true) | Out-Null
            $cancelled = $true
            break
        }
        Start-Sleep -Milliseconds 100
    }
    if ($cancelled) {
        Write-Launcher 'перезапуск отменён' Yellow
        break
    }
}

Read-Host 'Нажмите Enter, чтобы закрыть окно' | Out-Null
