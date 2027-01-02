<#
.SYNOPSIS
    Builds and signs the Sekai Android tablet APK directly from Cargo + Android SDK/NDK.
.DESCRIPTION
    Compiles `crates/sekai-android` for the requested Android ABIs (defaults to `arm64-v8a`),
    packages `AndroidManifest.xml` and `assets/icon-256.png` with `aapt2`, embeds uncompressed
    16 KB page-aligned native libraries, and signs the output APK with `apksigner`.
    Supply SEKAI_ANDROID_KEYSTORE_PASS via the environment, including for local debug keys.
#>
[CmdletBinding()]
param(
    [string[]]$Abis = @("arm64-v8a"),
    [ValidateSet("release", "dev")]
    [string]$Profile = "release",
    [int]$ApiLevel = 29,
    [string]$OutPath = ""
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

if (-not $env:SEKAI_ANDROID_KEYSTORE_PASS) {
    throw "Set SEKAI_ANDROID_KEYSTORE_PASS for the selected signing key."
}

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
Push-Location $RepoRoot
try {
    # 1. Read package version from root Cargo.toml (SSOT).
    $CargoToml = Get-Content -Raw -Path (Join-Path $RepoRoot "Cargo.toml")
    if ($CargoToml -notmatch '(?m)^version\s*=\s*"(\d+)\.(\d+)\.(\d+)"') {
        throw "Failed to parse semantic version from Cargo.toml"
    }
    $VerMajor = [int]$Matches[1]
    $VerMinor = [int]$Matches[2]
    $VerPatch = [int]$Matches[3]
    $VersionName = "$VerMajor.$VerMinor.$VerPatch"
    $VersionCode = $VerMajor * 10000 + $VerMinor * 100 + $VerPatch

    # 2. Discover Android SDK, NDK, build-tools, platform jar, and JDK 17+.
    $SdkRoot = @($env:ANDROID_SDK_ROOT, $env:ANDROID_HOME, (Join-Path $env:LOCALAPPDATA "Android\Sdk")) |
        Where-Object { $_ -and (Test-Path $_) } |
        Select-Object -First 1
    if (-not $SdkRoot) {
        throw "Android SDK not found. Set ANDROID_SDK_ROOT or install via Android Studio."
    }

    $NdkRoot = @($env:ANDROID_NDK_HOME, $env:ANDROID_NDK_ROOT) |
        Where-Object { $_ -and (Test-Path $_) } |
        Select-Object -First 1
    if (-not $NdkRoot) {
        $NdkDir = Join-Path $SdkRoot "ndk"
        if (Test-Path $NdkDir) {
            $NdkRoot = Get-ChildItem -Path $NdkDir -Directory |
                Sort-Object Name -Descending |
                Select-Object -ExpandProperty FullName -First 1
        }
    }
    if (-not $NdkRoot) {
        throw "Android NDK not found under '$SdkRoot\ndk'. Install NDK r27+ or set ANDROID_NDK_HOME."
    }

    $BuildToolsDir = Get-ChildItem -Path (Join-Path $SdkRoot "build-tools") -Directory -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending |
        Select-Object -ExpandProperty FullName -First 1
    if (-not $BuildToolsDir) {
        throw "Android build-tools not found under '$SdkRoot\build-tools'."
    }

    $PlatformDir = Get-ChildItem -Path (Join-Path $SdkRoot "platforms") -Directory -ErrorAction SilentlyContinue |
        Where-Object { Test-Path (Join-Path $_.FullName "android.jar") } |
        Sort-Object Name -Descending |
        Select-Object -ExpandProperty FullName -First 1
    if (-not $PlatformDir) {
        throw "Android platform SDK (android.jar) not found under '$SdkRoot\platforms'."
    }
    $AndroidJar = Join-Path $PlatformDir "android.jar"

    # Prefer Android Studio JBR (Java 17/21) when system PATH or JAVA_HOME points to legacy Java 8.
    $StudioJbr = "C:\Program Files\Android\Android Studio\jbr"
    $NeedJbr = $true
    if ($env:JAVA_HOME -and (Test-Path (Join-Path $env:JAVA_HOME "bin\java.exe"))) {
        $javaMajor = (Get-Item (Join-Path $env:JAVA_HOME "bin\java.exe")).VersionInfo.FileMajorPart
        if ($javaMajor -ge 17) {
            $NeedJbr = $false
        }
    }
    if ($NeedJbr -and (Test-Path (Join-Path $StudioJbr "bin\java.exe"))) {
        $env:JAVA_HOME = $StudioJbr
    }
    if ($env:JAVA_HOME) {
        $env:PATH = "$(Join-Path $env:JAVA_HOME 'bin');$env:PATH"
    }

    $KeytoolExe = if ($env:JAVA_HOME -and (Test-Path (Join-Path $env:JAVA_HOME "bin\keytool.exe"))) {
        Join-Path $env:JAVA_HOME "bin\keytool.exe"
    } else {
        "keytool.exe"
    }
    $JarExe = if ($env:JAVA_HOME -and (Test-Path (Join-Path $env:JAVA_HOME "bin\jar.exe"))) {
        Join-Path $env:JAVA_HOME "bin\jar.exe"
    } else {
        "jar.exe"
    }
    $Aapt2Exe = Join-Path $BuildToolsDir "aapt2.exe"
    $ZipalignExe = Join-Path $BuildToolsDir "zipalign.exe"
    $ApksignerBat = Join-Path $BuildToolsDir "apksigner.bat"
    $NdkBin = Join-Path $NdkRoot "toolchains\llvm\prebuilt\windows-x86_64\bin"
    $LlvmAr = Join-Path $NdkBin "llvm-ar.exe"
    $LlvmStrip = Join-Path $NdkBin "llvm-strip.exe"

    # Normalize comma-separated ABI list (e.g. `-Abis "arm64-v8a,x86_64"`).
    $NormalizedAbis = @()
    foreach ($item in $Abis) {
        foreach ($part in ($item -split ",")) {
            $trimmed = $part.Trim()
            if ($trimmed) { $NormalizedAbis += $trimmed }
        }
    }

    $AbiMap = @{
        "arm64-v8a" = @{
            RustTarget = "aarch64-linux-android"
            ClangPrefix = "aarch64-linux-android"
            CargoEnv = "AARCH64_LINUX_ANDROID"
            CcEnv = "aarch64_linux_android"
        }
        "x86_64" = @{
            RustTarget = "x86_64-linux-android"
            ClangPrefix = "x86_64-linux-android"
            CargoEnv = "X86_64_LINUX_ANDROID"
            CcEnv = "x86_64_linux_android"
        }
    }

    $WorkDir = Join-Path $RepoRoot "target\android-apk"
    $StageDir = Join-Path $WorkDir "stage"
    if (Test-Path -LiteralPath $StageDir) {
        foreach ($dir in @((Join-Path $RepoRoot 'target'), $WorkDir, $StageDir)) {
            if ((Get-Item -LiteralPath $dir).Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "Refusing to clear a redirected staging directory: $dir"
            }
        }
        Remove-Item -Recurse -Force -LiteralPath $StageDir
    }
    New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

    $CargoDirName = if ($Profile -eq "release") { "release" } else { "debug" }

    # 3. Compile `sekai-android` cdylib for each requested ABI.
    foreach ($abi in $NormalizedAbis) {
        if (-not $AbiMap.ContainsKey($abi)) {
            throw "Unsupported Android ABI '$abi'. Supported ABIs: arm64-v8a, x86_64."
        }
        $info = $AbiMap[$abi]
        $clangCmd = Join-Path $NdkBin "$($info.ClangPrefix)$ApiLevel-clang.cmd"
        $clangxxCmd = Join-Path $NdkBin "$($info.ClangPrefix)$ApiLevel-clang++.cmd"
        if (-not (Test-Path $clangCmd)) {
            throw "NDK clang wrapper not found: $clangCmd"
        }

        Set-Item -Path "Env:CARGO_TARGET_$($info.CargoEnv)_LINKER" -Value $clangCmd
        Set-Item -Path "Env:CC_$($info.CcEnv)" -Value $clangCmd
        Set-Item -Path "Env:CXX_$($info.CcEnv)" -Value $clangxxCmd
        Set-Item -Path "Env:AR_$($info.CcEnv)" -Value $LlvmAr

        Write-Host "==> Compiling sekai-android ($Profile) for $abi ($($info.RustTarget))..."
        $cargoArgs = @("build", "--locked", "-p", "sekai-android", "--target", $info.RustTarget)
        if ($Profile -eq "release") {
            $cargoArgs += "--release"
        }
        & cargo @cargoArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed for target $($info.RustTarget)"
        }

        $builtSo = Join-Path $RepoRoot "target\$($info.RustTarget)\$CargoDirName\libsekai_android.so"
        if (-not (Test-Path $builtSo)) {
            throw "Expected shared library missing: $builtSo"
        }
        $abiOutDir = Join-Path $StageDir "lib\$abi"
        New-Item -ItemType Directory -Force -Path $abiOutDir | Out-Null
        $stagedSo = Join-Path $abiOutDir "libsekai_android.so"
        Copy-Item -Force $builtSo $stagedSo
        if ($Profile -eq "release" -and (Test-Path $LlvmStrip)) {
            & $LlvmStrip --strip-unneeded $stagedSo
            if ($LASTEXITCODE -ne 0) {
                throw "llvm-strip failed on $stagedSo"
            }
        }
    }

    # 4. Stage Android resources and AGPL/third-party license notices.
    $ResStage = Join-Path $StageDir "res"
    New-Item -ItemType Directory -Force -Path (Join-Path $ResStage "values") | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $ResStage "mipmap-xhdpi") | Out-Null
    Copy-Item -Force (Join-Path $RepoRoot "packaging\android\res\values\strings.xml") (Join-Path $ResStage "values\strings.xml")
    Copy-Item -Force (Join-Path $RepoRoot "assets\icon-256.png") (Join-Path $ResStage "mipmap-xhdpi\ic_launcher.png")

    $AssetsStage = Join-Path $StageDir "assets"
    $LicDir = Join-Path $AssetsStage "licenses"
    New-Item -ItemType Directory -Force -Path (Join-Path $LicDir "civ-atlas-terrain") | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $LicDir "fonts") | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $LicDir "epaint-default-fonts") | Out-Null
    Copy-Item -Force (Join-Path $RepoRoot "LICENSE-AGPL-3.0") (Join-Path $LicDir "LICENSE-AGPL-3.0")
    Copy-Item -Force (Join-Path $RepoRoot "LICENSE-MIT") (Join-Path $LicDir "LICENSE-MIT")
    Copy-Item -Force (Join-Path $RepoRoot "LICENSE-APACHE") (Join-Path $LicDir "LICENSE-APACHE")
    Copy-Item -Force (Join-Path $RepoRoot "NOTICE-ATLAS.md") (Join-Path $LicDir "NOTICE-ATLAS.md")
    Copy-Item -Force (Join-Path $RepoRoot "src\world\natural\biome\LICENSE-plotbiomes") (Join-Path $LicDir "LICENSE-plotbiomes")
    Copy-Item -Force (Join-Path $RepoRoot "assets\fonts\OFL.txt") (Join-Path $LicDir "fonts\OFL.txt")
    Copy-Item -Force (Join-Path $RepoRoot "assets\fonts\README.md") (Join-Path $LicDir "fonts\README.md")
    Copy-Item -Force (Join-Path $RepoRoot "packaging\steam\third-party-licenses\epaint-default-fonts\*") (Join-Path $LicDir "epaint-default-fonts")
    Copy-Item -Force (Join-Path $RepoRoot "crates\civ-atlas-terrain\LICENSE") (Join-Path $LicDir "civ-atlas-terrain\LICENSE")
    Copy-Item -Force (Join-Path $RepoRoot "crates\civ-atlas-terrain\NOTICE.md") (Join-Path $LicDir "civ-atlas-terrain\NOTICE.md")
    Copy-Item -Recurse (Join-Path $RepoRoot "crates\civ-atlas-terrain\licenses") (Join-Path $LicDir "civ-atlas-terrain")

    $CompiledResZip = Join-Path $StageDir "compiled_res.zip"
    & $Aapt2Exe compile --dir $ResStage -o $CompiledResZip
    if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }

    $UnalignedApk = Join-Path $StageDir "sekai-unaligned.apk"
    $ManifestPath = Join-Path $RepoRoot "packaging\android\AndroidManifest.xml"
    & $Aapt2Exe link `
        -o $UnalignedApk `
        -I $AndroidJar `
        --manifest $ManifestPath `
        --version-code $VersionCode `
        --version-name $VersionName `
        --min-sdk-version $ApiLevel `
        --target-sdk-version 35 `
        $CompiledResZip
    if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

    # 5. Add `assets/` (normalized POSIX `/` entry names) and `lib/` with true ZIP method 0 (STORED)
    #    required by Android `extractNativeLibs="false"` + 16 KB page alignment.
    & $JarExe uf $UnalignedApk -C $StageDir assets
    if ($LASTEXITCODE -ne 0) { throw "jar uf assets failed" }
    & $JarExe uf0 $UnalignedApk -C $StageDir lib
    if ($LASTEXITCODE -ne 0) { throw "jar uf0 lib failed" }

    # 6. Align to 16 KB ELF page boundaries (`-P 16`) and 4-byte zip alignment.
    $AlignedApk = Join-Path $StageDir "sekai-aligned.apk"
    & $ZipalignExe -P 16 -f 4 $UnalignedApk $AlignedApk
    if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }

    # 7. Sign APK (configured keystore or the local debug keystore).
    if (-not $OutPath) {
        $Suffix = if ($Profile -eq "release") { "" } else { "-debug" }
        $OutDir = Join-Path $RepoRoot "dist\android"
        New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
        $OutPath = Join-Path $OutDir "sekai-$VersionName-android-tablet$Suffix.apk"
    } else {
        $Parent = Split-Path -Parent $OutPath
        if ($Parent) { New-Item -ItemType Directory -Force -Path $Parent | Out-Null }
    }

    if ($env:SEKAI_ANDROID_KEYSTORE) {
        if (-not $env:SEKAI_ANDROID_KEY_ALIAS) {
            throw "SEKAI_ANDROID_KEYSTORE requires SEKAI_ANDROID_KEY_ALIAS."
        }
        $Keystore = $env:SEKAI_ANDROID_KEYSTORE
        $KeyAlias = $env:SEKAI_ANDROID_KEY_ALIAS
    } else {
        $Keystore = Join-Path $WorkDir "debug.keystore"
        $KeyAlias = "androiddebugkey"
        if (-not (Test-Path $Keystore)) {
            Write-Host "==> Generating local debug signing keystore..."
            & $KeytoolExe -genkeypair -v `
                -keystore $Keystore `
                -storepass:env SEKAI_ANDROID_KEYSTORE_PASS `
                -alias $KeyAlias `
                -keypass:env SEKAI_ANDROID_KEYSTORE_PASS `
                -keyalg RSA `
                -keysize 2048 `
                -validity 10000 `
                -dname "CN=Android Debug,O=Android,C=US" | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "keytool failed to generate debug keystore" }
        }
    }
    & $ApksignerBat sign `
        --ks $Keystore `
        --ks-key-alias $KeyAlias `
        --ks-pass "env:SEKAI_ANDROID_KEYSTORE_PASS" `
        --v4-signing-enabled false `
        --out $OutPath `
        $AlignedApk
    if ($LASTEXITCODE -ne 0) { throw "apksigner sign failed" }

    & $ApksignerBat verify --verbose $OutPath | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "apksigner verify failed" }
    & $ZipalignExe -c -P 16 4 $OutPath
    if ($LASTEXITCODE -ne 0) { throw "Signed APK alignment check failed" }

    $ApkInfo = Get-Item $OutPath
    $SizeMb = [math]::Round($ApkInfo.Length / 1MB, 2)
    Write-Host "==> Signed Android tablet APK ready: $($ApkInfo.FullName) ($SizeMb MB)"
} finally {
    Pop-Location
}
