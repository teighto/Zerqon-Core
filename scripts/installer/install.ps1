param(
    [string]$Path,
    [switch]$AcceptEula,
    [switch]$NoStart,
    [switch]$NoShortcuts,
    [ValidateSet('ask', 'local', 'network')]
    [string]$Access = 'ask'
)

$ErrorActionPreference = 'Stop'
$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
$Host.UI.RawUI.WindowTitle = 'Zerqon — установка'

function Write-Step($text) { Write-Host "==> $text" -ForegroundColor Cyan }
function Write-Done($text) { Write-Host "    $text" -ForegroundColor Green }
function Stop-Install($text) {
    Write-Host ""
    Write-Host "Ошибка: $text" -ForegroundColor Red
    Write-Host ""
    if (-not $NoStart) { Read-Host 'Нажмите Enter, чтобы закрыть' | Out-Null }
    exit 1
}

if (-not [Environment]::Is64BitOperatingSystem) { Stop-Install 'нужна 64-битная Windows' }

$archive = Get-ChildItem -Path $Here -Filter 'zerqon-*-windows-x86_64.zip' | Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $archive) { Stop-Install "рядом с установщиком нет архива zerqon-*-windows-x86_64.zip" }
$version = ($archive.BaseName -replace '^zerqon-', '' -replace '-windows-x86_64$', '')

Write-Host ""
Write-Host "  Zerqon $version — ядро Minecraft Java 26.3" -ForegroundColor White
Write-Host "  Установщик сервера" -ForegroundColor DarkGray
Write-Host ""

$default = Join-Path $env:USERPROFILE 'Zerqon'
if (-not $Path) {
    $answer = Read-Host "Папка установки [$default]"
    $Path = if ([string]::IsNullOrWhiteSpace($answer)) { $default } else { $answer.Trim('"', ' ') }
}
$Path = [IO.Path]::GetFullPath($Path)
if ($Path -match '[^\x20-\x7E]') {
    Write-Host "Внимание: путь содержит не-ASCII символы. Java будет храниться в общем кеше пользователя." -ForegroundColor Yellow
}

$exe = Join-Path $Path 'zerqon.exe'
$running = Get-Process -Name zerqon -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }
if ($running) { Stop-Install "сервер в $Path сейчас запущен. Остановите его командой stop и запустите установку снова" }

$update = Test-Path $exe
Write-Step ($(if ($update) { "Обновление сервера в $Path" } else { "Установка в $Path" }))
New-Item -ItemType Directory -Force -Path $Path | Out-Null

$temp = Join-Path ([IO.Path]::GetTempPath()) ("zerqon-install-" + [guid]::NewGuid().ToString('N'))
try {
    Write-Step 'Распаковка'
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::ExtractToDirectory($archive.FullName, $temp)

    Write-Step 'Проверка контрольных сумм'
    $sums = Join-Path $temp 'SHA256SUMS'
    if (-not (Test-Path $sums)) { Stop-Install 'в архиве нет SHA256SUMS' }
    $count = 0
    foreach ($line in Get-Content -LiteralPath $sums -Encoding UTF8) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        $expected, $name = $line -split '  ', 2
        $file = Join-Path $temp $name
        if (-not (Test-Path -LiteralPath $file)) { Stop-Install "в архиве нет файла $name" }
        $actual = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $expected) { Stop-Install "контрольная сумма не совпала: $name" }
        $count++
    }
    Write-Done "$count файлов проверено"

    Write-Step 'Копирование файлов'
    Get-ChildItem -LiteralPath $temp -Force | ForEach-Object {
        Copy-Item -LiteralPath $_.FullName -Destination $Path -Recurse -Force
    }
    foreach ($file in 'zerqon-launcher.ps1', 'Zerqon.cmd') {
        Copy-Item -LiteralPath (Join-Path $Here $file) -Destination $Path -Force
    }
    $old = Join-Path $Path 'START.cmd'
    if (Test-Path $old) { Remove-Item -LiteralPath $old -Force }
    Write-Done 'готово'
}
finally {
    if (Test-Path $temp) { Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Step 'Создание конфигурации'
& $exe --init --directory $Path | Out-Null
if ($LASTEXITCODE -ne 0) { Stop-Install 'zerqon.exe --init завершился с ошибкой' }
& $exe --check-config --directory $Path | Out-Null
if ($LASTEXITCODE -ne 0) { Stop-Install 'конфигурация сервера не прошла проверку' }
Write-Done 'server.properties и server.settings на месте'

$eula = Join-Path $Path 'eula.txt'
$accepted = (Test-Path $eula) -and ((Get-Content -LiteralPath $eula -Raw) -match '(?m)^\s*eula\s*=\s*true\s*$')
if (-not $accepted) {
    Write-Host ""
    Write-Host "Для запуска нужно принять лицензионное соглашение Minecraft (EULA):" -ForegroundColor White
    Write-Host "  https://aka.ms/MinecraftEULA" -ForegroundColor Cyan
    if (-not $AcceptEula) {
        $reply = Read-Host 'Вы принимаете EULA? (да/нет)'
        $AcceptEula = $reply -match '^(да|д|yes|y)$'
    }
    if ($AcceptEula) {
        $text = "eula=true`n"
        [IO.File]::WriteAllText($eula, $text, (New-Object Text.UTF8Encoding $false))
        Write-Done 'EULA принята'
    } else {
        Write-Host '    EULA не принята — запускатор спросит ещё раз при старте' -ForegroundColor Yellow
    }
}

$properties = Join-Path $Path 'server.properties'
$lines = [IO.File]::ReadAllLines($properties)
$local = $lines -contains 'server-ip=127.0.0.1'
if ($local -and $Access -eq 'ask') {
    Write-Host ""
    Write-Host "Сейчас сервер доступен только с этого компьютера." -ForegroundColor White
    $reply = Read-Host 'Открыть доступ для других игроков по сети/интернету? (да/нет)'
    $Access = if ($reply -match '^(да|д|yes|y)$') { 'network' } else { 'local' }
}
if ($local -and $Access -eq 'network') {
    Write-Step 'Открытие доступа по сети'
    $lines = $lines | ForEach-Object { if ($_ -eq 'server-ip=127.0.0.1') { 'server-ip=' } else { $_ } }
    [IO.File]::WriteAllLines($properties, [string[]]$lines, (New-Object Text.UTF8Encoding $false))
    $port = (($lines | Where-Object { $_ -like 'server-port=*' }) -replace '^server-port=', '')
    if (-not $port) { $port = '25565' }
    $rule = "netsh advfirewall firewall delete rule name=`"Zerqon Server`" >nul 2>&1 & netsh advfirewall firewall add rule name=`"Zerqon Server`" dir=in action=allow protocol=TCP localport=$port"
    try {
        $process = Start-Process -FilePath cmd.exe -ArgumentList "/c $rule" -Verb RunAs -WindowStyle Hidden -Wait -PassThru
        if ($process.ExitCode -eq 0) { Write-Done "порт $port открыт в брандмауэре Windows" }
        else { Write-Host "    не удалось добавить правило брандмауэра (код $($process.ExitCode))" -ForegroundColor Yellow }
    } catch {
        Write-Host "    правило брандмауэра не добавлено: нужны права администратора" -ForegroundColor Yellow
    }
    Write-Host "    Для игры через интернет пробросьте TCP-порт $port на роутере" -ForegroundColor Gray
}

if (-not $NoShortcuts) {
    Write-Step 'Ярлыки'
    $shell = New-Object -ComObject WScript.Shell
    $targets = @(
        (Join-Path ([Environment]::GetFolderPath('Desktop')) 'Zerqon Server.lnk'),
        (Join-Path ([Environment]::GetFolderPath('Programs')) 'Zerqon Server.lnk')
    )
    foreach ($target in $targets) {
        $link = $shell.CreateShortcut($target)
        $link.TargetPath = Join-Path $Path 'Zerqon.cmd'
        $link.WorkingDirectory = $Path
        $link.IconLocation = "$exe,0"
        $link.Description = 'Запустить сервер Zerqon'
        $link.Save()
    }
    Write-Done 'на рабочем столе и в меню Пуск'
}

Write-Host ""
Write-Host "Zerqon $version установлен в $Path" -ForegroundColor Green
Write-Host "Подключение: Minecraft Java 26.3 -> localhost:25565" -ForegroundColor Gray
Write-Host ""

if (-not $NoStart) {
    Write-Step 'Запуск сервера'
    Start-Process -FilePath (Join-Path $Path 'Zerqon.cmd') -WorkingDirectory $Path
}
