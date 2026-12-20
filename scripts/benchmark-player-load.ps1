#requires -Version 7.0
<#
Run from the checkout with a release build, prepared data and an existing
test eula.txt. Every case gets a new loopback-only server directory.
Reports, worlds and the copied executable remain under target/validation/players.
#>
param(
    [Parameter(Mandatory)][string]$Eula,
    [ValidateRange(1,5000)][int[]]$Clients = @(1,10,50,100,250,500,1000),
    [ValidateRange(1,600)][int]$Seconds = 12,
    [ValidateRange(1,20)][int]$MoveHz = 10,
    [ValidateSet('release','debug')][string]$Build = 'release',
    [ValidateSet('idle','move','edit','mixed','crowd','spread')][string]$Scenario = 'idle',
    [ValidateRange(10,100)][int]$StaggerMs = 50,
    [ValidateRange(0,120)][int]$WarmupSeconds = 5,
    [ValidateSet(1,8)][int]$ViewDistance = 1,
    [switch]$SpawnMobs,
    [ValidateRange(0,128)][int]$InitialMobs = 0
)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'This harness measures the server process with Windows counters.' }
if ($Scenario -notin @('idle','crowd','spread') -and ($Clients -gt 64)) { throw 'At most 64 clients can use the movement lanes.' }
if ($Scenario -ne 'spread' -and ($Clients -gt 1000)) { throw 'More than 1000 clients require a prepared spread fixture.' }
if ($Scenario -ne 'spread' -and ($SpawnMobs -or $ViewDistance -ne 1)) { throw 'Custom view and spawning require spread.' }
if ($InitialMobs -and -not $SpawnMobs) { throw 'InitialMobs requires SpawnMobs.' }
if (-not (Select-String -LiteralPath $Eula -Pattern '^eula=true$' -Quiet)) { throw 'Provide an accepted test eula.txt.' }
$root = Split-Path -Parent $PSScriptRoot
$data = Join-Path $root '.cache/vanilla/26.3'
if (-not (Test-Path -LiteralPath (Join-Path $data 'prepared.json'))) { throw 'Game data must be prepared before the test.' }
$run = Join-Path $root "target/validation/players/$([Guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $run | Out-Null
$binary = Join-Path $run 'zerqon.exe'
Copy-Item -LiteralPath (Join-Path $root "target/$Build/zerqon.exe") -Destination $binary
$hash = (Get-FileHash -LiteralPath $binary).Hash
Write-Output "Results directory $run"

function New-BenchmarkProcess([string]$Program, [string[]]$Arguments) {
    $start = [System.Diagnostics.ProcessStartInfo]::new($Program)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.Environment['RUST_LOG'] = 'info,zerqon::connection=debug,zerqon::server=debug'
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    return [System.Diagnostics.Process]::Start($start)
}

function Get-BenchmarkFreeMiB {
    return [int]((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1024)
}

foreach ($count in $Clients) {
    if ((Get-BenchmarkFreeMiB) -lt 3072) { throw "Less than 3 GiB free before case $count" }
    $folder = Join-Path $run "$count"
    if (Test-Path -LiteralPath $folder) { throw 'Repeated case, use a unique group size.' }
    New-Item -ItemType Directory -Path $folder | Out-Null
    Copy-Item -LiteralPath $Eula -Destination (Join-Path $folder 'eula.txt')
    $extraSettings = ''
    $extraOptions = @()
    $deadline = $Seconds + $count * 0.05 + 55
    if ($Scenario -eq 'spread') {
        $fixture = if ($ViewDistance -eq 1) { "spread-world-$count" } else { "spread-v$ViewDistance-world-$count" }
        $source = Join-Path $root "target/validation/$fixture"
        $manifest = Get-Content -Raw -LiteralPath (Join-Path $source 'spread-manifest.json') | ConvertFrom-Json
        $groups = [Math]::Ceiling($count / 20)
        $visible = [Collections.Generic.HashSet[string]]::new()
        for ($g = 0; $g -lt $groups; $g++) {
            $cx = 4 * ($g % 16)
            $cz = 4 * [Math]::Floor($g / 16)
            for ($x = $cx - $ViewDistance; $x -le $cx + $ViewDistance; $x++) {
                for ($z = $cz - $ViewDistance; $z -le $cz + $ViewDistance; $z++) {
                    [void]$visible.Add("$x,$z")
                }
            }
        }
        if ($InitialMobs -gt $groups) { throw 'At most one initial mob per group.' }
        if ($manifest.verified -ne $true -or $manifest.players -ne $count -or
            $manifest.seed -ne 42 -or $manifest.groups -ne $groups -or
            $manifest.view_distance -ne $ViewDistance -or $manifest.view_chunks -ne $visible.Count -or
            $manifest.stored_chunks -lt $manifest.view_chunks) {
            throw 'The verified spread fixture does not match the requested workload.'
        }
        if ((Get-Item -LiteralPath $source).Attributes -band [IO.FileAttributes]::ReparsePoint -or
            (Get-ChildItem -LiteralPath $source -Force -Recurse -Attributes ReparsePoint)) {
            throw 'Fixture cannot contain links.'
        }
        if ((Get-BenchmarkFreeMiB) -lt 4096) { throw 'Less than 4 GiB free before spread workload.' }
        $worlds = Join-Path $folder 'worlds'
        New-Item -ItemType Directory -Path $worlds | Out-Null
        Copy-Item -Recurse -LiteralPath $source -Destination (Join-Path $worlds 'world')
        $extraSettings = "chunk_cache_capacity=8192`nnetwork_threads=6`nworld_threads=8"
        $extraOptions = @('--warmup-seconds', $WarmupSeconds, '--stagger-ms', $StaggerMs,
                         '--ready-file', (Join-Path $folder 'ready.json'))
        $extraOptions += @('--view-distance', $ViewDistance)
        if ($SpawnMobs) { $extraOptions += '--require-mobs' }
        $deadline = $Seconds + $WarmupSeconds + $count * $StaggerMs / 1000 + 300
    }
    Set-Content -LiteralPath (Join-Path $folder 'server.properties') -Encoding utf8NoBOM -Value @"
server-ip=127.0.0.1
server-port=0
online-mode=false
max-players=$count
gamemode=creative
view-distance=$ViewDistance
network-compression-threshold=256
level-type=flat
level-seed=42
"@
    Set-Content -LiteralPath (Join-Path $folder 'server.settings') -Encoding utf8NoBOM -Value @"
max_connections=$([Math]::Max(128,$count))
spawn_mobs=$($SpawnMobs.IsPresent.ToString().ToLowerInvariant())
connection_throttle_ms=0
update_check=false
auto_download_runtime=false
$extraSettings
"@
    $server = New-BenchmarkProcess $binary @('--directory',$folder,'--data',$data,'--no-color')
    $serverErr = $server.StandardError.ReadToEndAsync()
    $serverOut = $null
    $load = $null
    $port = $null
    $clock = [Diagnostics.Stopwatch]::StartNew()
    try {
        while ($clock.Elapsed.TotalSeconds -lt 45) {
            $next = $server.StandardOutput.ReadLineAsync()
            if (-not $next.Wait(45000) -or $null -eq $next.Result) { break }
            if ($next.Result -match 'Listening on 127\.0\.0\.1:(\d+)') { $port = $Matches[1]; break }
        }
        if (-not $port) { throw "No loopback listener for case $count" }
        $species = @('pig','cow','sheep','chicken')
        for ($i=0; $i -lt $InitialMobs; $i++) {
            $g = [int][Math]::Floor($i * $groups / $InitialMobs)
            $x = 10 + 64 * ($g % 16)
            $z = 10 + 64 * [int][Math]::Floor($g / 16)
            $kind = $species[$i % $species.Length]
            $server.StandardInput.WriteLine("summon $kind $x.5 64 $z.5")
            $confirmed = $false
            while (-not $confirmed) {
                $next = $server.StandardOutput.ReadLineAsync()
                if (-not $next.Wait(15000) -or $null -eq $next.Result -or $next.Result.Contains('Command failed')) {
                    throw "Failed to confirm seeded mob $i."
                }
                $confirmed = $next.Result.Contains("Summoned minecraft:$kind")
            }
        }
        if ($InitialMobs) { Write-Output "Seeded $InitialMobs mobs with natural spawning enabled" }
        $serverOut = $server.StandardOutput.ReadToEndAsync()
        $report = Join-Path $folder 'load.json'
        $loadArgs = @(
            (Join-Path $PSScriptRoot 'load-test.py'), '--port', $port, '--clients', $count,
            '--duration', $Seconds, '--scenario', $Scenario, '--move-hz', $MoveHz, '--output', $report) + $extraOptions
        $load = New-BenchmarkProcess (Get-Command python.exe).Source $loadArgs
        $loadOut = $load.StandardOutput.ReadToEndAsync()
        $loadErr = $load.StandardError.ReadToEndAsync()
        $server.Refresh()
        $cpu = $server.TotalProcessorTime.TotalSeconds
        $clock.Restart()
        $minimumFree = Get-BenchmarkFreeMiB
        $polls = 0
        while (-not $load.WaitForExit(1000)) {
            if ($server.HasExited) { throw 'Server exited during the case.' }
            if ($clock.Elapsed.TotalSeconds -gt $deadline) { throw 'Load client timeout.' }
            $minimumFree = [Math]::Min($minimumFree, (Get-BenchmarkFreeMiB))
            if ($minimumFree -lt 2048) { throw 'Less than 2 GiB free during the case.' }
            $polls++
            if ($Scenario -eq 'spread' -and $polls % 5 -eq 0) {
                $server.StandardInput.WriteLine('tps')
                $server.Refresh()
                "$([Math]::Round($clock.Elapsed.TotalSeconds,1)) $($server.WorkingSet64) $($server.TotalProcessorTime.TotalSeconds) $minimumFree" |
                    Add-Content -LiteralPath (Join-Path $folder 'samples.txt')
            }
        }
        $clock.Stop()
        $server.Refresh()
        $summary = [ordered]@{
            clients = $count
            scenario = $Scenario
            view_distance = $ViewDistance
            spawn_mobs = $SpawnMobs.IsPresent
            initial_mobs = $InitialMobs
            build = $Build
            server_sha256 = $hash
            client_exit = $load.ExitCode
            seconds = [Math]::Round($clock.Elapsed.TotalSeconds, 3)
            server_cpu_pct_one_core = [Math]::Round(100 * ($server.TotalProcessorTime.TotalSeconds - $cpu) / $clock.Elapsed.TotalSeconds, 2)
            server_peak_working_set_mib = [Math]::Round($server.PeakWorkingSet64 / 1MB, 2)
            minimum_system_free_mib = $minimumFree
        }
        $summary | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $folder 'process.json')
        Write-Output $loadOut.Result
        if ($load.ExitCode -ne 0) { throw "Workload failed for $count players. $($loadErr.Result)" }
    } finally {
        if ($load) {
            if (-not $load.HasExited) { $load.Kill($true); $load.WaitForExit() }
            $load.Dispose()
        }
        try {
            if (-not $server.HasExited) {
                $server.StandardInput.WriteLine('stop')
                if (-not $server.WaitForExit(120000)) {
                    $server.Kill()
                    $server.WaitForExit()
                    throw "Shutdown timeout for case $count"
                }
            }
            if ($serverOut) { $serverOut.Result | Set-Content -LiteralPath (Join-Path $folder 'server.log') }
            $serverErr.Result | Set-Content -LiteralPath (Join-Path $folder 'stderr.log')
            if ($server.ExitCode -ne 0) { throw "Server failed for case $count. $($serverErr.Result)" }
        } finally {
            $server.Dispose()
        }
    }
}
