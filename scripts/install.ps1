<#
.SYNOPSIS
    Download, verify, install or uninstall PingWAF on Windows.

.DESCRIPTION
    By default downloads the latest (or the requested -Version) PingWAF MSI
    from GitHub Releases, verifies its .sha256 checksum and installs it with
    msiexec /qn. A local MSI can be supplied with -MsiPath; its sibling
    .sha256 file is verified when present.

    After installing, runs "<InstallDir>\pingwaf.exe --version" and prints
    the result. Use -Uninstall to remove an installed copy.

.PARAMETER Version
    Release version to install (for example 0.33.38). Default "latest"
    resolves the newest GitHub release.

.PARAMETER MsiPath
    Path to a local PingWAF-<ver>-windows-amd64.msi. Skips downloading.

.PARAMETER Repo
    GitHub repository that hosts the releases (default shuaiZend/PingWAF).

.PARAMETER Quiet
    Suppress progress messages (msiexec always runs with /qn).

.PARAMETER Uninstall
    Uninstall instead of install. Uses -MsiPath when given, otherwise finds
    the ProductCode registered under DisplayName "PingWAF".

.PARAMETER InstallDir
    Installation directory. Defaults to the MSI's Program Files\PingWAF
    location; when installing it is passed to msiexec as INSTALLFOLDER.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File install.ps1 -MsiPath .\PingWAF-0.33.38-windows-amd64.msi -Quiet

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File install.ps1 -Version latest

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall -Quiet
#>
param(
    [string]$Version = "latest",
    [string]$MsiPath = "",
    [string]$Repo = "shuaiZend/PingWAF",
    [switch]$Quiet,
    [switch]$Uninstall,
    [string]$InstallDir = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Write-Step {
    param([string]$Message)
    if (-not $Quiet) { Write-Host $Message }
}

function Fail {
    param([string]$Message)
    Write-Error $Message
    exit 1
}

function Get-FileSha256 {
    param([string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Read-Sha256File {
    param([string]$Path)
    $text = [System.IO.File]::ReadAllText($Path)
    if ($text -match '(?im)^\s*([0-9a-f]{64})\s+\*?(.+?)\s*$') {
        return $Matches[1].ToLowerInvariant()
    }
    Fail "install.ps1: $Path does not contain a valid sha256 line"
}

function Assert-Checksum {
    param([string]$File, [string]$ShaFile)
    if (-not (Test-Path -LiteralPath $ShaFile -PathType Leaf)) {
        Fail "install.ps1: checksum file not found: $ShaFile"
    }
    $expected = Read-Sha256File -Path $ShaFile
    $actual = Get-FileSha256 -Path $File
    if ($actual -ne $expected) {
        Fail ("install.ps1: sha256 mismatch for {0}`n  expected: {1}`n  actual:   {2}" -f $File, $expected, $actual)
    }
    Write-Step "sha256 verified: $([System.IO.Path]::GetFileName($File))"
}

function Get-ProgramFilesDir {
    # Prefer the shell folder API so the path is right in both 32-bit and
    # 64-bit PowerShell; fall back to the environment variable.
    $dir = [Environment]::GetFolderPath('ProgramFiles')
    if ([string]::IsNullOrWhiteSpace($dir)) { $dir = $env:ProgramFiles }
    if ([string]::IsNullOrWhiteSpace($dir)) {
        Fail "install.ps1: cannot determine the Program Files directory"
    }
    return $dir
}

function Find-PingWafProductCode {
    $uninstallRoots = @(
        'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
        'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall'
    )
    foreach ($rootPath in $uninstallRoots) {
        if (-not (Test-Path -LiteralPath $rootPath)) { continue }
        $entries = Get-ChildItem -LiteralPath $rootPath -ErrorAction SilentlyContinue
        foreach ($entry in $entries) {
            $props = Get-ItemProperty -LiteralPath $entry.PSPath -ErrorAction SilentlyContinue
            if ($null -eq $props) { continue }
            if (-not $props.PSObject.Properties['DisplayName']) { continue }
            if ($props.DisplayName -eq 'PingWAF') {
                return $entry.PSChildName
            }
        }
    }
    return $null
}

function Wait-ForProductRemoval {
    param([string]$ProductCode, [int]$TimeoutSeconds = 60)
    if (-not $ProductCode) { return $true }
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        if (-not (Find-PingWafProductCode)) { return $true }
        Start-Sleep -Milliseconds 500
    }
    return (-not (Find-PingWafProductCode))
}

function Invoke-MsiExec {
    param([string[]]$Arguments)
    $proc = Start-Process -FilePath 'msiexec.exe' -ArgumentList $Arguments -Wait -PassThru
    return $proc.ExitCode
}

function Resolve-ReleaseVersion {
    if ([string]::IsNullOrWhiteSpace($Version) -or $Version.ToLowerInvariant() -eq 'latest') {
        $apiUrl = "https://api.github.com/repos/$Repo/releases/latest"
        Write-Step "resolving latest release from $apiUrl"
        $headers = @{
            'User-Agent' = 'pingwaf-install-ps1'
            'Accept'     = 'application/vnd.github+json'
        }
        $release = Invoke-RestMethod -Uri $apiUrl -Headers $headers -UseBasicParsing
        if ($null -eq $release -or [string]::IsNullOrWhiteSpace([string]$release.tag_name)) {
            Fail "install.ps1: GitHub release API returned no tag_name for $Repo"
        }
        $tag = ([string]$release.tag_name).Trim()
    }
    else {
        $tag = $Version.Trim()
    }
    if ($tag.StartsWith('v') -or $tag.StartsWith('V')) { $tag = $tag.Substring(1) }
    if ($tag -notmatch '^\d+\.\d+\.\d+') {
        Fail "install.ps1: invalid version '$Version' (expected x.y.z)"
    }
    return $tag
}

function Get-Or-DownloadMsi {
    $tempDir = Join-Path ([System.IO.Path]::GetTempPath()) 'pingwaf-install'
    if (-not (Test-Path -LiteralPath $tempDir)) {
        New-Item -ItemType Directory -Path $tempDir -Force | Out-Null
    }

    if (-not [string]::IsNullOrWhiteSpace($MsiPath)) {
        if (-not (Test-Path -LiteralPath $MsiPath -PathType Leaf)) {
            Fail "install.ps1: MSI not found: $MsiPath"
        }
        $msi = (Resolve-Path -LiteralPath $MsiPath).Path
        $shaFile = "$msi.sha256"
        if (Test-Path -LiteralPath $shaFile -PathType Leaf) {
            Assert-Checksum -File $msi -ShaFile $shaFile
        }
        else {
            $hash = Get-FileSha256 -Path $msi
            Write-Step "no .sha256 next to $msi; computed sha256 $hash"
        }
        return $msi
    }

    $releaseVersion = Resolve-ReleaseVersion
    $fileName = "PingWAF-$releaseVersion-windows-amd64.msi"
    $baseUrl = "https://github.com/$Repo/releases/download/v$releaseVersion"
    $msiUrl = "$baseUrl/$fileName"
    $shaUrl = "$msiUrl.sha256"
    $msiDest = Join-Path $tempDir $fileName
    $shaDest = "$msiDest.sha256"

    Write-Step "downloading $msiUrl"
    try {
        Invoke-WebRequest -Uri $msiUrl -OutFile $msiDest -UseBasicParsing -Headers @{ 'User-Agent' = 'pingwaf-install-ps1' }
        Invoke-WebRequest -Uri $shaUrl -OutFile $shaDest -UseBasicParsing -Headers @{ 'User-Agent' = 'pingwaf-install-ps1' }
    }
    catch {
        Fail "install.ps1: download failed for version $releaseVersion`: $($_.Exception.Message)"
    }
    Assert-Checksum -File $msiDest -ShaFile $shaDest
    return $msiDest
}

function Invoke-Uninstall {
    if (-not [string]::IsNullOrWhiteSpace($MsiPath)) {
        if (-not (Test-Path -LiteralPath $MsiPath -PathType Leaf)) {
            Fail "install.ps1: MSI not found: $MsiPath"
        }
        $msi = (Resolve-Path -LiteralPath $MsiPath).Path
        $code = Find-PingWafProductCode
        Write-Step "uninstalling with $msi"
        $exit = Invoke-MsiExec -Arguments @('/x', "`"$msi`"", '/qn', '/norestart')
        if ($exit -ne 0 -and $exit -ne 3010) {
            Fail "install.ps1: msiexec /x failed with exit code $exit"
        }
        if ($code) {
            if (-not (Wait-ForProductRemoval -ProductCode $code)) {
                Fail "install.ps1: PingWAF is still registered after uninstall (ProductCode $code)"
            }
        }
        Write-Host "PingWAF uninstalled."
        exit 0
    }

    $code = Find-PingWafProductCode
    if (-not $code) {
        Fail "install.ps1: PingWAF is not installed (no Uninstall entry with DisplayName 'PingWAF')"
    }
    Write-Step "uninstalling ProductCode $code"
    $exit = Invoke-MsiExec -Arguments @('/x', $code, '/qn', '/norestart')
    if ($exit -ne 0 -and $exit -ne 3010) {
        Fail "install.ps1: msiexec /x $code failed with exit code $exit"
    }
    if (-not (Wait-ForProductRemoval -ProductCode $code)) {
        Fail "install.ps1: PingWAF is still registered after uninstall (ProductCode $code)"
    }
    Write-Host "PingWAF uninstalled (ProductCode $code)."
    exit 0
}

# -- Main -----------------------------------------------------------------------
if ($Uninstall) {
    Invoke-Uninstall
}

$msiFile = Get-Or-DownloadMsi

$installArgs = @('/i', "`"$msiFile`"", '/qn', '/norestart')
if (-not [string]::IsNullOrWhiteSpace($InstallDir)) {
    $installArgs += "INSTALLFOLDER=`"$InstallDir`""
}

Write-Step "installing $msiFile"
$installExit = Invoke-MsiExec -Arguments $installArgs
if ($installExit -ne 0 -and $installExit -ne 3010) {
    Fail "install.ps1: msiexec /i failed with exit code $installExit"
}
if ($installExit -eq 3010) {
    Write-Step "installer requested a reboot to finish."
}

if (-not [string]::IsNullOrWhiteSpace($InstallDir)) {
    $targetDir = $InstallDir
}
else {
    $targetDir = Join-Path (Get-ProgramFilesDir) 'PingWAF'
}
$exePath = Join-Path $targetDir 'pingwaf.exe'
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    Fail "install.ps1: pingwaf.exe not found after install at $exePath"
}

try {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $exePath
    $psi.Arguments = '--version'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $proc = [System.Diagnostics.Process]::Start($psi)
    $stdout = $proc.StandardOutput.ReadToEnd()
    $stderr = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    $versionExit = $proc.ExitCode
}
catch {
    Fail "install.ps1: failed to run $exePath --version: $($_.Exception.Message)"
}
if ($versionExit -ne 0) {
    Fail "install.ps1: $exePath --version exited with $versionExit ($($stderr.Trim()))"
}
$versionText = ($stdout + $stderr).Trim()
if ([string]::IsNullOrWhiteSpace($versionText)) {
    Fail "install.ps1: $exePath --version printed nothing"
}
Write-Host $versionText
Write-Step "PingWAF installed to $targetDir"
exit 0
