<#
.SYNOPSIS
    Assembles a DRM-free, AGPL-3.0 SteamPipe depot directory for Sekai on Windows.

.DESCRIPTION
    Verifies git build identity (including untracked non-ignored files), builds a fresh
    locked release binary (unless -AllowDirtyStaging + -SkipBuild/-BinaryPath is explicitly
    requested for local preview), and stages sekai.exe, a populated SOURCE-OFFER.txt,
    README.md, and the complete license and attribution tree into dist/steam/content/windows
    using temp-directory staging with backup rollback on failure.

    Formal public releases MUST be built cleanly without -AllowDirtyStaging, -SkipBuild,
    or custom -BinaryPath so SOURCE-OFFER.txt and the compiled binary match the exact
    committed, publicly pushed git commit.

.EXAMPLE
    .\packaging\steam\package-steam.ps1
    .\packaging\steam\package-steam.ps1 -AllowDirtyStaging
    .\packaging\steam\package-steam.ps1 -SkipBuild -BinaryPath .\target\release\sekai.exe -AllowDirtyStaging
#>
param(
    [switch]$SkipBuild,
    [switch]$AllowDirtyStaging,
    [string]$BinaryPath = "",
    [string]$OutputDir = "dist/steam/content/windows"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Test-IsReparsePoint {
    param([string]$PathToCheck)
    if (-not (Test-Path -LiteralPath $PathToCheck)) {
        return $false
    }
    $item = Get-Item -LiteralPath $PathToCheck -Force
    return (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)
}

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..\..")).Path
Push-Location -LiteralPath $RepoRoot

$StageDir = $null
$BackupDir = $null
$Dest = $null
$PrevBuildSha = $env:SEKAI_BUILD_GIT_SHA
$PrevBuildDirty = $env:SEKAI_BUILD_GIT_DIRTY

try {
    # 1. Validate OutputDir strictly inside <RepoRoot>\dist\steam\content\ and reject symlinks/reparse points.
    $AllowedRoot = [System.IO.Path]::GetFullPath((Join-Path $RepoRoot "dist\steam\content"))
    $CandidateDest = if ([System.IO.Path]::IsPathRooted($OutputDir)) {
        [System.IO.Path]::GetFullPath($OutputDir)
    } else {
        [System.IO.Path]::GetFullPath((Join-Path $RepoRoot $OutputDir))
    }
    $AllowedPrefix = $AllowedRoot.TrimEnd('\', '/') + [System.IO.Path]::DirectorySeparatorChar
    if (-not $CandidateDest.StartsWith($AllowedPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to stage outside '$AllowedRoot': '$CandidateDest'"
    }
    $RelativeUnderContent = $CandidateDest.Substring($AllowedPrefix.Length).TrimEnd('\', '/')
    if ($RelativeUnderContent -notin @("windows")) {
        throw "Unsupported Windows depot target subdirectory '$RelativeUnderContent' (expected 'windows')."
    }
    foreach ($ancestor in @(
        (Join-Path $RepoRoot "dist"),
        (Join-Path $RepoRoot "dist\steam"),
        $AllowedRoot,
        $CandidateDest
    )) {
        if (Test-IsReparsePoint -PathToCheck $ancestor) {
            throw "Refusing to stage through symlink or junction: '$ancestor'"
        }
    }
    $Dest = $CandidateDest

    # 2. Formal release mode forbids reusing unverified prebuilt binaries.
    $UsingPrebuilt = $SkipBuild -or (-not [string]::IsNullOrWhiteSpace($BinaryPath))
    if ($UsingPrebuilt -and -not $AllowDirtyStaging) {
        throw "Refusing -SkipBuild or custom -BinaryPath without -AllowDirtyStaging. Formal AGPL-3.0 releases must perform a fresh locked build from a clean committed tree so the binary matches SOURCE-OFFER.txt."
    }

    # 3. Extract authoritative package version & exact git build identity (including untracked files).
    $Utf8NoBom = [System.Text.UTF8Encoding]::new($false)
    $CargoToml = [System.IO.File]::ReadAllText((Join-Path $RepoRoot "Cargo.toml"), $Utf8NoBom)
    if ($CargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
        throw "Could not parse package version from Cargo.toml"
    }
    $PkgVersion = $Matches[1]

    $GitSha = (git rev-parse HEAD | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($GitSha)) {
        throw "git rev-parse HEAD failed; cannot record AGPL corresponding source commit."
    }
    $GitStatus = (git status --porcelain --untracked-files=all | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "git status failed."
    }
    $IsDirty = -not [string]::IsNullOrWhiteSpace($GitStatus)
    if ($IsDirty -and -not $AllowDirtyStaging) {
        throw "Working tree has uncommitted or untracked files. Formal AGPL-3.0 releases must be staged from a clean, committed, pushed commit (pass -AllowDirtyStaging for local preview only)."
    }

    $IsPreview = $IsDirty -or $UsingPrebuilt -or $AllowDirtyStaging
    $TagsAtHead = @(git tag --points-at HEAD)
    if ($LASTEXITCODE -ne 0) {
        $TagsAtHead = @()
    }
    $ExpectedTag = "v$PkgVersion"
    $TreeStatus = if ($IsPreview) {
        "dirty-local-preview (LOCAL TESTING ONLY - DO NOT DISTRIBUTE PUBLICLY)"
    } else {
        "clean"
    }
    $GitRef = if (-not $IsPreview -and ($TagsAtHead -contains $ExpectedTag)) {
        $ExpectedTag
    } else {
        $GitSha
    }

    # 4. Build release binary with locked dependencies & explicit verified identity env vars,
    #    and read the exact executable path reported by Cargo (immune to custom CARGO_TARGET_DIR).
    if (-not $SkipBuild) {
        $env:SEKAI_BUILD_GIT_SHA = $GitSha
        $env:SEKAI_BUILD_GIT_DIRTY = if ($IsPreview) { "1" } else { "0" }
        Write-Host "[Sekai] Building release binary (cargo build --release --locked --bin sekai --message-format=json)..." -ForegroundColor Cyan
        $CargoLines = @(cargo build --release --locked --bin sekai --message-format=json)
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
        $BuiltExecutable = ""
        foreach ($line in $CargoLines) {
            if ([string]::IsNullOrWhiteSpace($line) -or -not $line.TrimStart().StartsWith("{")) {
                continue
            }
            $msg = $line | ConvertFrom-Json
            if ($msg.reason -eq "compiler-artifact" -and
                $null -ne $msg.target -and
                $msg.target.name -eq "sekai" -and
                ($msg.target.kind -contains "bin") -and
                -not [string]::IsNullOrWhiteSpace($msg.executable)) {
                $BuiltExecutable = [string]$msg.executable
            }
        }
        if ([string]::IsNullOrWhiteSpace($BuiltExecutable)) {
            throw "cargo build did not report an executable artifact for bin 'sekai'."
        }
        $BinaryPath = $BuiltExecutable

        # Re-verify HEAD and clean status after build so the staged metadata matches the compiled binary.
        $PostGitSha = (git rev-parse HEAD | Out-String).Trim()
        if ($LASTEXITCODE -ne 0 -or $PostGitSha -ne $GitSha) {
            throw "HEAD changed during build ($GitSha -> $PostGitSha); aborting staging."
        }
        if (-not $IsPreview) {
            $PostStatus = (git status --porcelain --untracked-files=all | Out-String).Trim()
            if ($LASTEXITCODE -ne 0 -or -not [string]::IsNullOrWhiteSpace($PostStatus)) {
                throw "Working tree became dirty during build; aborting formal staging."
            }
        }
    }

    if ([string]::IsNullOrWhiteSpace($BinaryPath)) {
        throw "No release binary path available."
    } elseif (-not [System.IO.Path]::IsPathRooted($BinaryPath)) {
        $BinaryPath = Join-Path $RepoRoot $BinaryPath
    }
    if (-not (Test-Path -LiteralPath $BinaryPath -PathType Leaf)) {
        throw "Release binary not found at: $BinaryPath"
    }

    # 5. Stage into a fresh temp directory on the same volume, then swap with backup rollback.
    $SteamDistRoot = Join-Path $RepoRoot "dist\steam"
    New-Item -ItemType Directory -Force -Path $AllowedRoot | Out-Null
    $StageDir = Join-Path $SteamDistRoot (".staging-windows-" + [System.Guid]::NewGuid().ToString("N"))
    $LicenseDir = Join-Path $StageDir "licenses"
    $AtlasLicenseDir = Join-Path $LicenseDir "civ-atlas-terrain"
    $FontsLicenseDir = Join-Path $LicenseDir "fonts"
    $EpaintLicenseDir = Join-Path $LicenseDir "epaint-default-fonts"
    New-Item -ItemType Directory -Force -Path $AtlasLicenseDir, $FontsLicenseDir, $EpaintLicenseDir | Out-Null

    Copy-Item -LiteralPath $BinaryPath -Destination (Join-Path $StageDir "sekai.exe")
    Copy-Item -LiteralPath (Join-Path $RepoRoot "README.md") -Destination (Join-Path $StageDir "README.md")

    # Render SOURCE-OFFER.txt with exact build/source metadata (explicit UTF-8 read & write).
    $SourceOfferTemplate = [System.IO.File]::ReadAllText(
        (Join-Path $RepoRoot "packaging\steam\SOURCE-OFFER.txt"),
        $Utf8NoBom
    )
    $RenderedOffer = $SourceOfferTemplate `
        -replace '@SEKAI_VERSION@', $PkgVersion `
        -replace '@SEKAI_GIT_SHA@', $GitSha `
        -replace '@SEKAI_TREE_STATUS@', $TreeStatus `
        -replace '@SEKAI_GIT_REF@', $GitRef
    if ($RenderedOffer -match '@SEKAI_') {
        throw "Unresolved placeholder left in rendered SOURCE-OFFER.txt"
    }
    [System.IO.File]::WriteAllText(
        (Join-Path $StageDir "SOURCE-OFFER.txt"),
        $RenderedOffer,
        $Utf8NoBom
    )

    # Copy complete AGPL-3.0 + third-party + bundled font + epaint_default_fonts license tree.
    Copy-Item -LiteralPath (Join-Path $RepoRoot "LICENSE-AGPL-3.0") -Destination (Join-Path $LicenseDir "LICENSE-AGPL-3.0")
    Copy-Item -LiteralPath (Join-Path $RepoRoot "LICENSE-MIT") -Destination (Join-Path $LicenseDir "LICENSE-MIT")
    Copy-Item -LiteralPath (Join-Path $RepoRoot "LICENSE-APACHE") -Destination (Join-Path $LicenseDir "LICENSE-APACHE")
    Copy-Item -LiteralPath (Join-Path $RepoRoot "NOTICE-ATLAS.md") -Destination (Join-Path $LicenseDir "NOTICE-ATLAS.md")
    Copy-Item -LiteralPath (Join-Path $RepoRoot "src\world\natural\biome\LICENSE-plotbiomes") -Destination (Join-Path $LicenseDir "LICENSE-plotbiomes")
    Copy-Item -LiteralPath (Join-Path $RepoRoot "assets\fonts\OFL.txt") -Destination (Join-Path $FontsLicenseDir "OFL.txt")
    Copy-Item -LiteralPath (Join-Path $RepoRoot "assets\fonts\README.md") -Destination (Join-Path $FontsLicenseDir "README.md")

    $EpaintSourceDir = Join-Path $RepoRoot "packaging\steam\third-party-licenses\epaint-default-fonts"
    foreach ($fontLicense in @("UFL.txt", "Hack-Regular.txt", "NotoEmoji-OFL.txt", "emoji-icon-font-mit-license.txt")) {
        $src = Join-Path $EpaintSourceDir $fontLicense
        if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
            throw "Missing required embedded font license file: $src"
        }
        Copy-Item -LiteralPath $src -Destination (Join-Path $EpaintLicenseDir $fontLicense)
    }

    Copy-Item -LiteralPath (Join-Path $RepoRoot "crates\civ-atlas-terrain\LICENSE") -Destination (Join-Path $AtlasLicenseDir "LICENSE")
    Copy-Item -LiteralPath (Join-Path $RepoRoot "crates\civ-atlas-terrain\NOTICE.md") -Destination (Join-Path $AtlasLicenseDir "NOTICE.md")
    $AtlasSubLicenses = Join-Path $RepoRoot "crates\civ-atlas-terrain\licenses"
    if (Test-Path -LiteralPath $AtlasSubLicenses -PathType Container) {
        Copy-Item -Recurse -LiteralPath $AtlasSubLicenses -Destination (Join-Path $AtlasLicenseDir "licenses")
    }

    # Swap staged directory into $Dest with backup rollback on failure.
    if (Test-Path -LiteralPath $Dest) {
        $BackupDir = Join-Path $SteamDistRoot (".backup-windows-" + [System.Guid]::NewGuid().ToString("N"))
        Move-Item -LiteralPath $Dest -Destination $BackupDir
    }
    Move-Item -LiteralPath $StageDir -Destination $Dest
    $StageDir = $null
    if ($null -ne $BackupDir -and (Test-Path -LiteralPath $BackupDir)) {
        Remove-Item -Recurse -Force -LiteralPath $BackupDir
        $BackupDir = $null
    }

    Write-Host "[Sekai] Steam depot staged at: $Dest (v$PkgVersion @ $GitSha [$TreeStatus])" -ForegroundColor Green
    Get-ChildItem -Recurse -LiteralPath $Dest | Select-Object FullName, Length | Format-Table -AutoSize
}
catch {
    if ($null -ne $BackupDir -and (Test-Path -LiteralPath $BackupDir) -and $null -ne $Dest -and -not (Test-Path -LiteralPath $Dest)) {
        Move-Item -LiteralPath $BackupDir -Destination $Dest
    }
    if ($null -ne $StageDir -and (Test-Path -LiteralPath $StageDir)) {
        Remove-Item -Recurse -Force -LiteralPath $StageDir
    }
    throw
}
finally {
    if ($null -eq $PrevBuildSha) {
        Remove-Item Env:SEKAI_BUILD_GIT_SHA -ErrorAction SilentlyContinue
    } else {
        $env:SEKAI_BUILD_GIT_SHA = $PrevBuildSha
    }
    if ($null -eq $PrevBuildDirty) {
        Remove-Item Env:SEKAI_BUILD_GIT_DIRTY -ErrorAction SilentlyContinue
    } else {
        $env:SEKAI_BUILD_GIT_DIRTY = $PrevBuildDirty
    }
    Pop-Location
}
