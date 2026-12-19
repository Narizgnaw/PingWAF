<#
.SYNOPSIS
    Build PingWAF Windows packages: MSI (WiX v3) and portable zip.

.DESCRIPTION
    Builds PingWAF-<Version>-windows-amd64.msi with candle.exe/light.exe from
    the WiX Toolset v3 and pingwaf-windows-amd64.zip, then writes a standard
    "<sha256>  <filename>" checksum file next to each artifact.

    Requires PowerShell 5+ and the WiX Toolset v3 (found on PATH or in
    C:\Program Files (x86)\WiX Toolset v3.14\bin).

.PARAMETER Binary
    Path to the built pingwaf.exe (required).

.PARAMETER Version
    Version number, e.g. 0.33.38 or v0.33.38 (required). Normalised to the
    numeric x.y.z form MSI requires.

.PARAMETER OutDir
    Directory that receives the .msi, .zip and their .sha256 files (required).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Binary,

    [Parameter(Mandatory = $true)]
    [string]$Version,

    [Parameter(Mandatory = $true)]
    [string]$OutDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Fail {
    param([string]$Message)
    Write-Error $Message
    exit 1
}

# -- Validate inputs ------------------------------------------------------------
if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) {
    Fail "package-windows.ps1: binary not found: $Binary"
}
$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path

# MSI ProductVersion only accepts numeric x.y.z (each part 0-65535): strip a
# leading v and any pre-release suffix, then verify the result.
$cleanVersion = $Version.Trim()
if ($cleanVersion.StartsWith('v') -or $cleanVersion.StartsWith('V')) {
    $cleanVersion = $cleanVersion.Substring(1)
}
$numericVersion = ($cleanVersion -split '[-+]')[0]
if ($numericVersion -notmatch '^\d+\.\d+\.\d+$') {
    Fail "package-windows.ps1: version '$Version' is not a numeric x.y.z version (got '$numericVersion')"
}
foreach ($part in $numericVersion.Split('.')) {
    if ([int]$part -gt 65535) {
        Fail "package-windows.ps1: version part '$part' in '$Version' exceeds the MSI limit of 65535"
    }
}

$binaryPath = (Resolve-Path -LiteralPath $Binary).Path
if (-not (Test-Path -LiteralPath $OutDir)) {
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
}
$outPath = (Resolve-Path -LiteralPath $OutDir).Path

$wxsSource = Join-Path $RepoRoot 'packaging\windows\pingwaf.wxs'
$iconSource = Join-Path $RepoRoot 'packaging\windows\pingwaf.ico'
$required = @(
    $wxsSource,
    $iconSource,
    (Join-Path $RepoRoot 'pingwaf.toml'),
    (Join-Path $RepoRoot 'README.md'),
    (Join-Path $RepoRoot 'LICENSE'),
    (Join-Path $RepoRoot 'WINDOWS.md')
)
foreach ($path in $required) {
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        Fail "package-windows.ps1: missing package input: $path"
    }
}

# -- Locate WiX v3 tools --------------------------------------------------------
function Find-WixTool {
    param([string]$Name)
    $cmd = Get-Command -Name $Name -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $candidates = @()
    if (${env:ProgramFiles(x86)}) {
        $candidates += (Join-Path ${env:ProgramFiles(x86)} "WiX Toolset v3.14\bin\$Name")
    }
    if ($env:ProgramFiles) {
        $candidates += (Join-Path $env:ProgramFiles "WiX Toolset v3.14\bin\$Name")
    }
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    return $null
}

$candle = Find-WixTool 'candle.exe'
$light = Find-WixTool 'light.exe'
if (-not $candle -or -not $light) {
    Fail ("package-windows.ps1: WiX Toolset v3 (candle.exe/light.exe) not found on PATH or in " +
          "'C:\Program Files (x86)\WiX Toolset v3.14\bin'. Install it with: choco install wixtoolset -y")
}

# -- Stage files ----------------------------------------------------------------
$workDir = Join-Path ([System.IO.Path]::GetTempPath()) ("pingwaf-win-" + [guid]::NewGuid().ToString('N'))
$stageDir = Join-Path $workDir 'stage'
$buildDir = Join-Path $workDir 'build'
New-Item -ItemType Directory -Path $stageDir, $buildDir -Force | Out-Null

try {
    Copy-Item -LiteralPath $binaryPath -Destination (Join-Path $stageDir 'pingwaf.exe') -Force
    Copy-Item -LiteralPath (Join-Path $RepoRoot 'pingwaf.toml') -Destination (Join-Path $stageDir 'pingwaf.toml') -Force
    Copy-Item -LiteralPath (Join-Path $RepoRoot 'README.md') -Destination (Join-Path $stageDir 'README.md') -Force
    Copy-Item -LiteralPath (Join-Path $RepoRoot 'LICENSE') -Destination (Join-Path $stageDir 'LICENSE') -Force
    Copy-Item -LiteralPath (Join-Path $RepoRoot 'WINDOWS.md') -Destination (Join-Path $stageDir 'WINDOWS.md') -Force
    Copy-Item -LiteralPath $iconSource -Destination (Join-Path $stageDir 'pingwaf.ico') -Force

    # Start-menu "PingWAF 控制台" shortcut target (installed as a .url file).
    $consoleUrl = "[InternetShortcut]`r`nURL=https://127.0.0.1:9080/`r`n"
    [System.IO.File]::WriteAllText(
        (Join-Path $stageDir 'pingwaf-console.url'),
        $consoleUrl,
        [System.Text.Encoding]::ASCII
    )

    # Optional installer helper shipped inside the portable zip (repo root
    # install.ps1 if present, otherwise the maintained scripts/install.ps1).
    $installPs1Source = $null
    foreach ($candidate in @((Join-Path $RepoRoot 'install.ps1'), (Join-Path $RepoRoot 'scripts\install.ps1'))) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $installPs1Source = $candidate
            break
        }
    }
    if ($installPs1Source) {
        Copy-Item -LiteralPath $installPs1Source -Destination (Join-Path $stageDir 'install.ps1') -Force
    }

    # -- Build MSI -------------------------------------------------------------
    $msiName = "PingWAF-$numericVersion-windows-amd64.msi"
    $wixobj = Join-Path $buildDir 'pingwaf.wixobj'
    $msiPath = Join-Path $outPath $msiName

    Write-Host "==> candle: $wxsSource"
    & $candle -nologo -arch x64 "-dVersion=$numericVersion" "-dBinDir=$stageDir" -out $wixobj $wxsSource
    if ($LASTEXITCODE -ne 0) {
        Fail "package-windows.ps1: candle.exe failed with exit code $LASTEXITCODE"
    }

    Write-Host "==> light: $msiName"
    # Per-machine package (ALLUSERS=1): Start menu / desktop shortcuts resolve
    # to the All Users profile, which the WiX ICE38/ICE43/ICE57 validators
    # wrongly flag as per-user profile data. Those three warnings are safe to
    # suppress for this layout; everything else stays validated.
    & $light -nologo -sice:ICE38 -sice:ICE43 -sice:ICE57 -pdbout "$buildDir\pingwaf.wixpdb" -out $msiPath $wixobj
    if ($LASTEXITCODE -ne 0) {
        Fail "package-windows.ps1: light.exe failed with exit code $LASTEXITCODE"
    }
    if (-not (Test-Path -LiteralPath $msiPath -PathType Leaf)) {
        Fail "package-windows.ps1: light.exe did not produce $msiPath"
    }

    # -- Portable zip ----------------------------------------------------------
    $zipName = 'pingwaf-windows-amd64.zip'
    $zipPath = Join-Path $outPath $zipName
    if (Test-Path -LiteralPath $zipPath) {
        Remove-Item -LiteralPath $zipPath -Force
    }
    Write-Host "==> zip: $zipName"
    $zipItems = @(
        (Join-Path $stageDir 'pingwaf.exe'),
        (Join-Path $stageDir 'pingwaf.toml'),
        (Join-Path $stageDir 'README.md'),
        (Join-Path $stageDir 'LICENSE'),
        (Join-Path $stageDir 'WINDOWS.md'),
        (Join-Path $stageDir 'pingwaf.ico'),
        (Join-Path $stageDir 'pingwaf-console.url')
    )
    if ($installPs1Source) {
        $zipItems += (Join-Path $stageDir 'install.ps1')
    }
    Compress-Archive -Path $zipItems -DestinationPath $zipPath -Force

    # -- Checksums -------------------------------------------------------------
    # Same standard format as sha256sum: "<lowercase hash>  <filename>" with
    # LF line endings so `sha256sum -c` on Linux can verify Windows assets.
    foreach ($artifact in @($msiPath, $zipPath)) {
        $name = [System.IO.Path]::GetFileName($artifact)
        $hash = (Get-FileHash -LiteralPath $artifact -Algorithm SHA256).Hash.ToLowerInvariant()
        $shaPath = "$artifact.sha256"
        [System.IO.File]::WriteAllText($shaPath, "$hash  $name`n", [System.Text.Encoding]::ASCII)
    }

    Write-Host "==> packages written to $outPath"
    foreach ($artifact in @($msiPath, "$msiPath.sha256", $zipPath, "$zipPath.sha256")) {
        $item = Get-Item -LiteralPath $artifact
        Write-Host ("{0,12}  {1}" -f $item.Length, $item.FullName)
    }
    foreach ($artifact in @($msiPath, $zipPath)) {
        $hash = (Get-FileHash -LiteralPath $artifact -Algorithm SHA256).Hash.ToLowerInvariant()
        Write-Host "$hash  $([System.IO.Path]::GetFileName($artifact))"
    }
}
finally {
    if (Test-Path -LiteralPath $workDir) {
        Remove-Item -LiteralPath $workDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
