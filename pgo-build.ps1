# Build Bootblock.exe with profile-guided optimisation (PGO).
#
# The compiler first builds an instrumented copy of the emulator, which plays your own
# WHDLoad games without a window, a minute each (of Amiga time) at each speed setting
# (7 MHz, 14 MHz and Max), and records which code paths are hot.
# It then builds Bootblock.exe again using that record. The result runs the same games
# identically, using about a quarter less CPU time.
#
# Usage (from this folder, in PowerShell):
#   .\pgo-build.ps1                          # folders from target\release\bootblock.cfg
#   .\pgo-build.ps1 -Roms D:\Amiga\ROMs -WHDLoad D:\Amiga\WHDLoad -Games D:\Amiga\Games
# Optional: -Count 12 (games to play), -Frames 3000 (frames per game and speed, 50 = one second).
#
# Needs rustup (it adds the llvm-tools component once). Takes several minutes. A later
# plain "cargo build --release" builds without PGO again.

param(
    [string]$Roms,
    [string]$WHDLoad,
    [string]$Games,
    [int]$Count = 12,
    [int]$Frames = 3000
)

$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

# Folders: as given, else the ones chosen in Bootblock.
$cfg = Join-Path $PSScriptRoot 'target\release\bootblock.cfg'
if ((-not $Roms -or -not $WHDLoad -or -not $Games) -and (Test-Path $cfg)) {
    foreach ($line in Get-Content $cfg) {
        if (-not $Roms -and $line -match '^roms=(.+)$') { $Roms = $Matches[1].Trim() }
        if (-not $WHDLoad -and $line -match '^whdload=(.+)$') { $WHDLoad = $Matches[1].Trim() }
        if (-not $Games -and $line -match '^games=(.+)$') { $Games = $Matches[1].Trim() }
    }
}
if (-not $Roms -or -not $WHDLoad -or -not $Games) {
    throw 'Give -Roms, -WHDLoad and -Games folders, or run Bootblock once and choose them there.'
}

$kick = Get-ChildItem -Path $Roms -Recurse -File -Include 'kick40068.A1200*' |
    Where-Object { $_.Extension -ne '.RTB' } | Select-Object -First 1
if (-not $kick) { throw "kick40068.A1200.rom not found in $Roms" }

$drawers = @(Get-ChildItem -Path $Games -Recurse -File -Filter '*.slave' |
    ForEach-Object { $_.DirectoryName } | Sort-Object -Unique)
if ($drawers.Count -eq 0) { throw "No WHDLoad games (.slave files) found in $Games" }
if ($drawers.Count -gt $Count) { $drawers = @($drawers | Get-Random -Count $Count -SetSeed 1) }

# llvm-profdata from the Rust toolchain in use, so its format matches the compiler's.
rustup component add llvm-tools
if ($LASTEXITCODE) { throw 'rustup component add llvm-tools failed' }
$sysroot = (rustc --print sysroot).Trim()
$hostTriple = ((rustc -vV) | Select-String '^host: (.+)$').Matches[0].Groups[1].Value.Trim()
$profdata = Join-Path $sysroot "lib\rustlib\$hostTriple\bin\llvm-profdata.exe"
if (-not (Test-Path $profdata)) { throw "llvm-profdata not found at $profdata" }

# The emulator's speed variables, cleared between runs and at the end.
function Clear-SpeedVariables {
    Remove-Item Env:\AMIGA_A500, Env:\AMIGA_STOCK, Env:\AMIGA_SPEED, Env:\AMIGA_MAX -ErrorAction SilentlyContinue
}

$data = Join-Path $PSScriptRoot 'target\pgo-data'
$merged = Join-Path $PSScriptRoot 'target\pgo.profdata'
try {
    # 1. Instrumented emulator (the command-line one: same emulation code as Bootblock).
    Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory $data | Out-Null
    $env:CARGO_ENCODED_RUSTFLAGS = "-Cprofile-generate=$data"
    cargo build --release -p machine --bin bootblock-headless --target-dir target\pgo-gen
    if ($LASTEXITCODE) { throw 'Instrumented build failed' }

    # 2. Play the games: press fire now and then and push up, to get past title screens.
    $gen = Join-Path $PSScriptRoot 'target\pgo-gen\release\bootblock-headless.exe'
    # Each speed as Bootblock sets it up, told to the emulator by these variables. For Max,
    # 0.5 (seconds a frame) lets it climb as on a PC that is never too slow, although the
    # instrumented build is.
    $speeds = [ordered]@{
        '7 MHz'  = @{ AMIGA_A500 = '1' }
        '14 MHz' = @{ AMIGA_STOCK = '1'; AMIGA_SPEED = '7' }
        'Max'    = @{ AMIGA_MAX = '0.5' }
    }
    $i = 0
    foreach ($d in $drawers) {
        $i++
        foreach ($speed in $speeds.GetEnumerator()) {
            Write-Host "[$i/$($drawers.Count)] $($speed.Key): $d"
            Clear-SpeedVariables
            foreach ($v in $speed.Value.GetEnumerator()) { Set-Item "Env:\$($v.Key)" $v.Value }
            & $gen --kick $kick.FullName --whdload $WHDLoad --game $d --frames $Frames --fire 1000 --fire 2000 --joy u@2200-2600 *> $null
        }
    }
    Clear-SpeedVariables

    # 3. Merge the record and build Bootblock.exe with it.
    & $profdata merge -o $merged $data
    if ($LASTEXITCODE) { throw 'llvm-profdata merge failed' }
    $env:CARGO_ENCODED_RUSTFLAGS = "-Cprofile-use=$merged"
    cargo build --release
    if ($LASTEXITCODE) { throw 'Optimised build failed' }
    Write-Host 'Done: target\release\Bootblock.exe is built with PGO.'
}
finally {
    Remove-Item Env:\CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
    Clear-SpeedVariables
}
