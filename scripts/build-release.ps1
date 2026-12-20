<#
.SYNOPSIS
Builds and packages the portable Windows x64 release (cekcokgg.exe and cekcokgg-launcher.exe).
.DESCRIPTION
Both programs are built from the current checkout with a fresh build ID (commit + time) that is
compiled into them (apps/larp/build.rs, launcher/src-tauri/build.rs). Before and after zipping,
the script checks that both executables carry that ID, so an executable left over from an
earlier build or another target folder can never be packaged. It also refuses a checkout with
uncommitted changes and versions that disagree between the launcher manifests and CHANGELOG.md.
.PARAMETER TargetDir
Cargo output directory. Defaults to CARGO_TARGET_DIR, then the checkout's target directory.
The launcher is built into <TargetDir>\launcher.
.PARAMETER SkipBuild
Packages existing builds. Both must carry a build ID of the current commit, from the same run
of this script.
.PARAMETER AllowDirty
Packages a checkout with uncommitted changes to tracked files (test builds only).
.PARAMETER NativeCpu
Compiles cekcokgg.exe with -C target-cpu=native instead of -C target-cpu=x86-64-v3 so local
builds target the host CPU's exact instruction set and scheduler (non-portable).
.PARAMETER PgoGenerate
Stage 1 of two-stage PGO: compiles cekcokgg.exe with -Cprofile-generate=<TargetDir>\pgo-data
so running a gameplay session writes .profraw files for -PgoUse.
.PARAMETER PgoUse
Stage 2 of two-stage PGO: path to a merged .profdata file or a directory of .profraw files
(automatically merged via llvm-profdata) used with -Cprofile-use=<profdata> + Fat LTO.
.EXAMPLE
.\scripts\build-release.ps1 -TargetDir F:\DevCaches\cekcokgg-fat
.EXAMPLE
.\scripts\build-release.ps1 -NativeCpu -AllowDirty
.EXAMPLE
.\scripts\build-release.ps1 -PgoGenerate -AllowDirty
.EXAMPLE
.\scripts\build-release.ps1 -PgoUse target\pgo-data -NativeCpu
#>
[CmdletBinding()]
param(
    [string]$TargetDir = $env:CARGO_TARGET_DIR,
    [switch]$SkipBuild,
    [switch]$AllowDirty,
    [switch]$NativeCpu,
    [switch]$PgoGenerate,
    [string]$PgoUse,
    [ValidateSet('fat', 'thin', 'off')]
    [string]$Lto = 'fat',
    [int]$CodegenUnits = 1,
    [switch]$Help
)

$ErrorActionPreference = 'Stop'
if ($Help) {
    Get-Help $PSCommandPath -Detailed
    return
}
if ($PgoGenerate -and $PgoUse) {
    throw 'Specify either -PgoGenerate or -PgoUse, not both.'
}
if ($SkipBuild -and ($PgoGenerate -or $PgoUse)) {
    throw '-PgoGenerate and -PgoUse cannot be combined with -SkipBuild.'
}

function Find-Dxc {
    if ($env:DXC) {
        $command = Get-Command -Name $env:DXC -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if (-not $command) { throw "DXC points to '$env:DXC', which could not be found." }
        return $command.Source
    }

    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    foreach ($root in @($kits, 'C:\VulkanSDK')) {
        $relativeDxc = if ($root -eq $kits) { 'x64\dxc.exe' } else { 'Bin\dxc.exe' }
        $versions = Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue |
            Where-Object Name -Match '^\d+\.\d+(\.\d+){0,2}$' |
            Sort-Object { [version]$_.Name } -Descending
        foreach ($version in $versions) {
            $candidate = Join-Path $version.FullName $relativeDxc
            if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
        }
    }

    $command = Get-Command -Name dxc.exe -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($command) { return $command.Source }
    throw 'DXC could not be found. Install the Windows or Vulkan SDK, or set DXC to dxc.exe.'
}

function Find-LlvmProfdata {
    $command = Get-Command -Name llvm-profdata -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($command) { return $command.Source }

    $sysroot = (& rustc --print sysroot 2>$null)
    if ($LASTEXITCODE -eq 0 -and $sysroot) {
        $candidate = Join-Path $sysroot.Trim() 'lib\rustlib\x86_64-pc-windows-msvc\bin\llvm-profdata.exe'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    throw "llvm-profdata.exe not found. Install it with 'rustup component add llvm-tools-preview' or pass a merged .profdata file to -PgoUse."
}

function Resolve-PgoProfile([string]$ProfilePath) {
    $resolved = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ProfilePath)
    if (-not (Test-Path -LiteralPath $resolved)) {
        throw "PGO profile path '$resolved' does not exist."
    }
    if (Test-Path -LiteralPath $resolved -PathType Container) {
        $profraws = @(Get-ChildItem -LiteralPath $resolved -Filter '*.profraw' -File | Sort-Object Name)
        $merged = Join-Path $resolved 'merged.profdata'
        if ($profraws.Count -gt 0) {
            $llvmProfdata = Find-LlvmProfdata
            Write-Host "Merging $($profraws.Count) PGO .profraw file(s) into '$merged'..."
            $profrawArgs = @($profraws | ForEach-Object { $_.FullName })
            & $llvmProfdata merge -o $merged @profrawArgs
            if ($LASTEXITCODE -ne 0) {
                throw "llvm-profdata merge failed with exit code $LASTEXITCODE."
            }
            return $merged
        }
        if (Test-Path -LiteralPath $merged -PathType Leaf) {
            return $merged
        }
        throw "No .profraw or merged.profdata files found in '$resolved'. Run a -PgoGenerate build first."
    }
    return $resolved
}

# The build IDs (`CEKCOKGG-BUILD-ID:<commit12>-<yyyyMMddHHmmss>;`) found in an executable's bytes.
function Get-BuildIds([byte[]]$Bytes) {
    $text = [Text.Encoding]::GetEncoding(28591).GetString($Bytes)
    @([regex]::Matches($text, 'CEKCOKGG-BUILD-ID:([0-9a-f]{12}-\d{14});') | ForEach-Object { $_.Groups[1].Value } |
        Select-Object -Unique)
}

# Throws unless the executable carries exactly the expected build ID.
function Assert-BuildId([string]$Name, [byte[]]$Bytes, [string]$Expected) {
    $ids = @(Get-BuildIds $Bytes)
    if ($ids.Count -ne 1 -or $ids[0] -ne $Expected) {
        $found = if ($ids.Count) { $ids -join ', ' } else { 'none (a build made outside this script)' }
        throw "$Name has build ID $found, expected $Expected. Refusing to package a stale or foreign build."
    }
}

# Runs a native command in a folder with extra environment variables, restoring them after.
function Invoke-Build([string]$Dir, [hashtable]$Env, [scriptblock]$Command) {
    $previous = @{}
    foreach ($name in $Env.Keys) {
        $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
        $val = $Env[$name]
        if ($null -eq $val) {
            Remove-Item -Path "Env:$name" -ErrorAction SilentlyContinue
        } else {
            [Environment]::SetEnvironmentVariable($name, $val, 'Process')
        }
    }
    Push-Location -LiteralPath $Dir
    # cargo and pnpm report progress on stderr; with output redirected, Windows PowerShell
    # turns each line into an error record, so failure is judged by the exit code alone.
    $ErrorActionPreference = 'Continue'
    try {
        & $Command
        if ($LASTEXITCODE -ne 0) { throw "Build step in '$Dir' failed with exit code $LASTEXITCODE." }
    } finally {
        Pop-Location
        foreach ($name in $previous.Keys) {
            $old = $previous[$name]
            if ($null -eq $old) {
                Remove-Item -Path "Env:$name" -ErrorAction SilentlyContinue
            } else {
                [Environment]::SetEnvironmentVariable($name, $old, 'Process')
            }
        }
    }
}

# Reads the version of `larp-launcher` from a Cargo.toml or Cargo.lock file.
function Get-LauncherVersion([string]$Path) {
    $text = Get-Content -Raw -LiteralPath $Path
    if ($Path -like '*.lock') {
        $m = [regex]::Match($text, '(?ms)\[\[package\]\]\s+name\s*=\s*"larp-launcher"\s+version\s*=\s*"([^"]+)"')
    } else {
        $m = [regex]::Match($text, '(?ms)^\[package\].*?^version\s*=\s*"([^"]+)"')
    }
    if (-not $m.Success) {
        throw "Could not read larp-launcher version from '$Path'."
    }
    $m.Groups[1].Value
}

$repo = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..')).FullName
if (-not $TargetDir) { $TargetDir = Join-Path $repo 'target' }
$TargetDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDir)
$launcherTargetDir = Join-Path $TargetDir 'launcher'
$targetTriple = 'x86_64-pc-windows-msvc'
$launcherDir = Join-Path $repo 'launcher'

# The commit being released, and a clean checkout so the build matches it.
$commit = (& git -C $repo rev-parse HEAD).Trim()
if ($LASTEXITCODE -ne 0 -or $commit -notmatch '^[0-9a-f]{40}$') { throw 'Could not read the checkout commit.' }
$dirty = & git -C $repo status --porcelain --untracked-files=no
if ($dirty -and -not $AllowDirty) {
    throw "The checkout has uncommitted changes:`n$($dirty -join "`n")`nCommit them or pass -AllowDirty."
}

# One version everywhere: the launcher reads its own to offer updates.
# Supports stable X.Y.Z and SemVer prereleases X.Y.Z-beta.N / X.Y.Z-rc.N (where
# CHANGELOG.md may already carry the base X.Y.Z section header).
$version = Get-LauncherVersion (Join-Path $launcherDir 'src-tauri\Cargo.toml')
$baseVersion = ($version -split '-', 2)[0]
$changelogVersion = ([regex]::Match((Get-Content -Raw -LiteralPath (Join-Path $repo 'CHANGELOG.md')), '(?m)^## (\d\S*)')).Groups[1].Value
$versions = [ordered]@{
    'launcher/src-tauri/Cargo.toml' = $version
    'launcher/src-tauri/Cargo.lock' = Get-LauncherVersion (Join-Path $launcherDir 'src-tauri\Cargo.lock')
    'launcher/src-tauri/tauri.conf.json' = (Get-Content -Raw -LiteralPath (Join-Path $launcherDir 'src-tauri\tauri.conf.json') | ConvertFrom-Json).version
    'launcher/package.json' = (Get-Content -Raw -LiteralPath (Join-Path $launcherDir 'package.json') | ConvertFrom-Json).version
}
$mismatches = @($versions.Values | Where-Object { $_ -isnot [string] -or $_ -cne $version })
$changelogOk = ($changelogVersion -ceq $version) -or ($version -cmatch '-(?:beta|rc)\.\d+$' -and $changelogVersion -ceq $baseVersion)
if ($version -cnotmatch '^\d+\.\d+\.\d+(?:-(?:beta|rc)\.\d+)?$' -or $mismatches.Count -or -not $changelogOk) {
    $versions['CHANGELOG.md'] = $changelogVersion
    throw "Versions disagree: $(($versions.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join ', ')."
}

$exe = Join-Path $TargetDir "$targetTriple\release\cekcokgg.exe"
$launcherExe = Join-Path $launcherTargetDir 'release\larp-launcher.exe'

if ($SkipBuild) {
    foreach ($path in @($exe, $launcherExe)) {
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
            throw "Release executable missing at '$path'. Run the script without -SkipBuild first."
        }
    }
    $ids = @(Get-BuildIds ([IO.File]::ReadAllBytes($exe)))
    if ($ids.Count -ne 1 -or -not $ids[0].StartsWith($commit.Substring(0, 12) + '-')) {
        throw "'$exe' was not built by this script from commit $($commit.Substring(0, 12)). Run without -SkipBuild."
    }
    $buildId = $ids[0]
} else {
    $buildId = $commit.Substring(0, 12) + '-' + (Get-Date).ToUniversalTime().ToString('yyyyMMddHHmmss')
    $dxc = Find-Dxc
    & $dxc -help | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "DXC failed to start at '$dxc'." }

    # pnpm builds the launcher's web UI: check for it (or corepack's) before the long fat-LTO
    # build rather than failing after it (#128).
    $pnpm = @(if (Get-Command pnpm -ErrorAction SilentlyContinue) {
        'pnpm'
    } elseif (Get-Command corepack -ErrorAction SilentlyContinue) {
        'corepack', 'pnpm'
    } else {
        throw "pnpm not found on PATH, and corepack is unavailable. Install pnpm or run 'corepack enable' before building a release."
    })
    $pnpmArgs = @($pnpm | Select-Object -Skip 1)
    # (judged by the exit code alone, as Invoke-Build does: corepack's pnpm writes a download
    # notice to stderr on first use)
    $preference = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $pnpm[0] @pnpmArgs --version | Out-Null
    } finally {
        $ErrorActionPreference = $preference
    }
    if ($LASTEXITCODE -ne 0) { throw "pnpm failed to start ('$($pnpm -join ' ') --version')." }

    # cekcokgg.exe: fat LTO and one codegen unit; default x86-64-v3 for portable ZIPs,
    # or native microarchitecture when -NativeCpu is requested for local builds.
    # CARGO_ENCODED_RUSTFLAGS (0x1f-separated) preserves paths containing spaces for PGO flags.
    $cpuFlag = if ($NativeCpu) { '-Ctarget-cpu=native' } else { '-Ctarget-cpu=x86-64-v3' }
    $encodedFlags = @($cpuFlag)
    if ($PgoGenerate) {
        $pgoOut = Join-Path $TargetDir 'pgo-data'
        New-Item -ItemType Directory -Path $pgoOut -Force | Out-Null
        $encodedFlags += "-Cprofile-generate=$pgoOut"
        Write-Host "PGO stage 1 (generate): instrumented build will write .profraw files to '$pgoOut'."
    } elseif ($PgoUse) {
        $profdata = Resolve-PgoProfile $PgoUse
        $encodedFlags += "-Cprofile-use=$profdata"
        $encodedFlags += '-Cllvm-args=-pgo-warn-missing-function'
        Write-Host "PGO stage 2 (use): optimizing with Fat LTO + '$profdata'."
    }
    Write-Host "[1/4] Building cekcokgg.exe (LTO=$Lto, codegen-units=$CodegenUnits, cpu=$cpuFlag)..."
    Invoke-Build $repo @{
        DXC = $dxc
        RUSTFLAGS = $null
        CARGO_ENCODED_RUSTFLAGS = ($encodedFlags -join [char]0x1f)
        CARGO_TARGET_DIR = $TargetDir
        CARGO_PROFILE_RELEASE_LTO = $Lto
        CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "$CodegenUnits"
        CEKCOKGG_BUILD_ID = $buildId
    } { cargo build --release --locked -p larp --bin cekcokgg --target $targetTriple }

    # cekcokgg-launcher.exe: the web UI, then the Tauri program that embeds it.
    Write-Host "[2/4] Building launcher web UI..."
    Invoke-Build $launcherDir @{ COREPACK_ENABLE_AUTO_PIN = '0' } { & $pnpm[0] @pnpmArgs install --frozen-lockfile }
    Invoke-Build $launcherDir @{ COREPACK_ENABLE_AUTO_PIN = '0' } { & $pnpm[0] @pnpmArgs build }
    Write-Host "[3/4] Building cekcokgg-launcher.exe..."
    Invoke-Build (Join-Path $launcherDir 'src-tauri') @{
        RUSTFLAGS = $null
        CARGO_ENCODED_RUSTFLAGS = $null
        CARGO_TARGET_DIR = $launcherTargetDir
        CEKCOKGG_BUILD_ID = $buildId
    } { cargo build --release --locked }
    Write-Host "[4/4] Verifying build IDs, shaders, and packaging ZIP..."
}

Assert-BuildId 'cekcokgg.exe' ([IO.File]::ReadAllBytes($exe)) $buildId
Assert-BuildId 'cekcokgg-launcher.exe' ([IO.File]::ReadAllBytes($launcherExe)) $buildId

# build.rs writes shader output below the checkout, independent of CARGO_TARGET_DIR.
$shaderSource = Join-Path $repo 'shaders\replace'
$shaderOutput = Join-Path $repo 'target\shader-replace'
# Exclude shaders listed in RETIRED (crates/larp-gpu/src/retired_shaders.rs) so clean installs
# do not ship unused graphics-stage replacements or log "is retired" lines on boot (#227).
$shaderReplaceRs = Get-Content -Raw (Join-Path $repo 'crates\larp-gpu\src\retired_shaders.rs')
$retiredBlock = [regex]::Match($shaderReplaceRs, '(?s)const RETIRED:\s*&\[&str\]\s*=\s*&\[(.*?)\];').Groups[1].Value
$retiredShaders = @([regex]::Matches($retiredBlock, '"([0-9a-f]{16}\.(?:compute|pixel|vertex|mesh))"') |
    ForEach-Object { $_.Groups[1].Value.ToLowerInvariant() })
$latestInclude = Get-ChildItem -LiteralPath (Join-Path $repo 'shaders') -File -Recurse |
    Where-Object Extension -In '.hlsli', '.h' |
    Sort-Object LastWriteTimeUtc -Descending |
    Select-Object -First 1
$sources = @(Get-ChildItem -LiteralPath $shaderSource -File |
    Where-Object Extension -In '.hlsl', '.views', '.interface', '.cbvs', '.srvs', '.tsrvs', '.tuavs' |
    Where-Object {
        $stem = [IO.Path]::GetFileNameWithoutExtension($_.Name).ToLowerInvariant()
        $retiredShaders -notcontains $stem
    })
if (-not ($sources | Where-Object Extension -EQ '.hlsl')) { throw 'No replacement shader sources found.' }

$shadowName = '191ecaed66eea3b1.compute.dxil'
$shaderFiles = [ordered]@{}
foreach ($source in $sources) {
    $name = if ($source.Extension -eq '.hlsl') {
        [IO.Path]::ChangeExtension($source.Name, '.dxil')
    } else {
        $source.Name
    }
    $checkOutput = {
        param($src, [string]$relName)
        $path = Join-Path $shaderOutput $relName
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing shader output '$path'." }
        $output = Get-Item -LiteralPath $path
        if ($src.Extension -eq '.hlsl') {
            if ($output.Length -lt 32 -or $output.LastWriteTimeUtc -lt $src.LastWriteTimeUtc -or
                ($latestInclude -and $output.LastWriteTimeUtc -lt $latestInclude.LastWriteTimeUtc)) {
                throw "Shader output '$path' is incomplete or stale. Rebuild before packaging."
            }
        } elseif ((Get-FileHash -LiteralPath $path).Hash -ne (Get-FileHash -LiteralPath $src.FullName).Hash) {
            throw "Shader metadata '$path' differs from its source. Rebuild before packaging."
        }
        $output
    }
    $shaderFiles[$name] = & $checkOutput $source $name
    if ($name -eq $shadowName) {
        $odName = "nvidia-od/$shadowName"
        $od = & $checkOutput $source $odName
        if ((Get-FileHash -LiteralPath $od.FullName).Hash -eq (Get-FileHash -LiteralPath $shaderFiles[$name].FullName).Hash) {
            throw "Blackwell shader '$odName' is identical to the optimized shader. Rebuild before packaging."
        }
        $shaderFiles[$odName] = $od
    }
}


$package = 'cekcokgg-win64'
$zipName = "$package.zip"
$dist = Join-Path $repo 'dist'
$release = Join-Path $dist $package
$stage = Join-Path $dist ('.release-' + [guid]::NewGuid().ToString('N') + '.part')
$payload = Join-Path $stage $package
$backup = Join-Path $stage 'previous'

$rootFiles = @('cekcokgg.exe', 'cekcokgg-launcher.exe', 'QUICKSTART.txt', 'LICENSE', 'README.md', 'CHANGELOG.md')
$subfolders = @{
    'scripts' = '^get-runtimes\.ps1$'
    'licenses' = '^(D3D12MA-(LICENSE|NOTICES)|VI-Ultrawide-CREDITS)\.txt$'
    'shader-replace' = '^[0-9a-f]{16}\.(compute|pixel|vertex|mesh)\.(dxil|views|interface|cbvs|srvs|tsrvs|tuavs)$'
}
$copies = [ordered]@{
    'LICENSE' = 'LICENSE'
    'README.md' = 'README.md'
    'CHANGELOG.md' = 'CHANGELOG.md'
    'scripts/get-runtimes.ps1' = 'scripts\get-runtimes.ps1'
    'licenses/D3D12MA-LICENSE.txt' = 'crates\larp-gpu\d3d12ma\LICENSE.txt'
    'licenses/D3D12MA-NOTICES.txt' = 'crates\larp-gpu\d3d12ma\NOTICES.txt'
    'licenses/VI-Ultrawide-CREDITS.txt' = 'crates\larp-ultrawide\CREDITS.txt'
}

# A release folder where someone installed runtimes or copied personal data is in use.
if (Test-Path -LiteralPath $release) {
    $existing = Get-Item -LiteralPath $release -Force
    if (-not $existing.PSIsContainer -or $existing.FullName -ne $release -or
        ($existing.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a normal release folder at '$release'."
    }
    foreach ($item in Get-ChildItem -LiteralPath $release -Force) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Move '$($item.FullName)' out of the release folder before rebuilding."
        }
        if ($item.PSIsContainer -and $item.Name -eq 'lang') {
            foreach ($localeDir in Get-ChildItem -LiteralPath $item.FullName -Force) {
                if (-not $localeDir.PSIsContainer -or ($localeDir.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                    $localeDir.Name -notmatch '^[a-z]{2}-[A-Z]{2}$') {
                    throw "Move '$($localeDir.FullName)' out of the release folder before rebuilding."
                }
                foreach ($langFile in Get-ChildItem -LiteralPath $localeDir.FullName -Force) {
                    if ($langFile.PSIsContainer -or ($langFile.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                        $langFile.Name -notmatch '\.json$') {
                        throw "Move '$($langFile.FullName)' out of the release folder before rebuilding."
                    }
                }
            }
        } elseif ($item.PSIsContainer -and $subfolders.ContainsKey($item.Name)) {
            foreach ($file in Get-ChildItem -LiteralPath $item.FullName -Force) {
                if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                    $file.Name -notmatch $subfolders[$item.Name]) {
                    throw "Move '$($file.FullName)' out of the release folder before rebuilding."
                }
            }
        } elseif ($item.PSIsContainer -or $item.Name -notin $rootFiles) {
            throw "Move '$($item.FullName)' out of the release folder before rebuilding."
        }
    }
}

try {
    New-Item -ItemType Directory -Path $payload -Force | Out-Null
    foreach ($folder in $subfolders.Keys) {
        New-Item -ItemType Directory -Path (Join-Path $payload $folder) | Out-Null
    }
    Copy-Item -LiteralPath $exe -Destination (Join-Path $payload 'cekcokgg.exe')
    Copy-Item -LiteralPath $launcherExe -Destination (Join-Path $payload 'cekcokgg-launcher.exe')
    $quickStart = @"
cekcokGG v$version - Quick Start
================================

1. Keep this entire folder OUTSIDE your game directory (e.g. C:\Games\cekcokGG\).
   Never overwrite original game files.

2. Run cekcokgg-launcher.exe.
   - Select your game folder containing game_scarlett_master.exe.
   - Open Setup (PC Setup) to check your drivers/pagefile and install runtimes
     (D3D12 Agility SDK, SDL3, DLSS/FSR/XeSS).

3. Pick your Profile (Low / Xbox S / Xbox X) and Language (English / Bahasa Indonesia),
   optionally click "Prepare Shaders", then click Play.

Controls:
  F9        Cycle performance HUD (Off / Simple / Full)
  F10       Open in-game settings & live Controls editor
  Alt+Enter Toggle Borderless Fullscreen / Windowed

Logs & Saves:
  Saves/Settings: %APPDATA%\app.cekcokgg.launcher\data
  Shader Cache:   %APPDATA%\app.cekcokgg.launcher\cache

Full guide & troubleshooting: README.md
"@
    Set-Content -LiteralPath (Join-Path $payload 'QUICKSTART.txt') -Value $quickStart -Encoding utf8
    foreach ($name in $copies.Keys) {
        Copy-Item -LiteralPath (Join-Path $repo $copies[$name]) -Destination (Join-Path $payload $name)
    }
    if ($shaderFiles.Contains("nvidia-od/$shadowName")) {
        New-Item -ItemType Directory -Path (Join-Path $payload 'shader-replace\nvidia-od') | Out-Null
    }
    foreach ($name in $shaderFiles.Keys) {
        Copy-Item -LiteralPath $shaderFiles[$name].FullName -Destination (Join-Path $payload "shader-replace/$name")
    }

    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = Join-Path $stage $zipName
    $entryNames = @('cekcokgg.exe', 'cekcokgg-launcher.exe', 'QUICKSTART.txt') + @($copies.Keys) +
        @($shaderFiles.Keys | ForEach-Object { "shader-replace/$_" })
    $archive = [IO.Compression.ZipFile]::Open($zip, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($entryName in $entryNames) {
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                $archive, (Join-Path $payload $entryName), $entryName, [IO.Compression.CompressionLevel]::Optimal)
        }
    } finally {
        $archive.Dispose()
    }

    # Check what was zipped, not only what was built: every file present, both programs this build.
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        $entries = @{}
        foreach ($entry in $archive.Entries) { $entries[$entry.FullName] = $entry }
        $missing = @($entryNames | Where-Object { -not $entries.ContainsKey($_) })
        if ($missing) { throw "The zip is missing: $($missing -join ', ')." }
        foreach ($name in @('cekcokgg.exe', 'cekcokgg-launcher.exe')) {
            $memory = New-Object IO.MemoryStream
            $stream = $entries[$name].Open()
            try { $stream.CopyTo($memory) } finally { $stream.Dispose() }
            Assert-BuildId "zipped $name" $memory.ToArray() $buildId
        }
    } finally {
        $archive.Dispose()
    }

    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
    $sums = Join-Path $stage 'SHA256SUMS.txt'
    Set-Content -LiteralPath $sums -Value "$hash  $zipName" -Encoding ascii

    if (Test-Path -LiteralPath $release) { [IO.Directory]::Move($release, $backup) }
    try {
        [IO.Directory]::Move($payload, $release)
    } catch {
        if (Test-Path -LiteralPath $backup) { [IO.Directory]::Move($backup, $release) }
        throw
    }
    Move-Item -LiteralPath $zip -Destination (Join-Path $dist $zipName) -Force
    Move-Item -LiteralPath $sums -Destination (Join-Path $dist 'SHA256SUMS.txt') -Force
} finally {
    $preserveBackup = (Test-Path -LiteralPath $backup) -and -not (Test-Path -LiteralPath $release)
    if ($preserveBackup) {
        Write-Warning "The previous release folder is still at '$backup'."
    } elseif (Test-Path -LiteralPath $stage -PathType Container) {
        $resolvedStage = (Resolve-Path -LiteralPath $stage).ProviderPath
        if ($resolvedStage -eq $stage -and $resolvedStage.StartsWith("$dist\", [StringComparison]::OrdinalIgnoreCase)) {
            Remove-Item -LiteralPath $resolvedStage -Recurse -Force
        }
    }
}

$zipSizeMb = [Math]::Round((Get-Item -LiteralPath (Join-Path $dist $zipName)).Length / 1MB, 1)
Write-Host "Wrote $(Join-Path $dist $zipName) ($zipSizeMb MB) and SHA256SUMS.txt: v$version, build $buildId ($(@($shaderFiles).Count) shader files)."
Write-Host "Extract dist\$zipName outside your game folder and run cekcokgg-launcher.exe (see QUICKSTART.txt)."
