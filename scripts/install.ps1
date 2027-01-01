#Requires -Version 5.1
<#
.SYNOPSIS
Installs, updates or removes Umayado on Windows.

.DESCRIPTION
One-line install:
  irm https://github.com/AiraCometes/umayado/releases/latest/download/install.ps1 | iex

Local usage:
  pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/install.ps1 [-Update]
      [-WaitPid <pid>] [-Relaunch] [-ExpectedSha256 <hex>] [-Clean]
      [-Uninstall] [-PurgeData]

The script verifies SHA256SUMS with Windows' built-in ssh-keygen -Y verify,
verifies the ZIP SHA-256 with Get-FileHash, swaps the install directory while
keeping %LOCALAPPDATA%\umayado untouched, and rolls back to <InstallDir>.prev
if the swap fails. No custom launcher, updater or signing tool is used.
#>
[CmdletBinding()]
param(
    [switch]$Update,
    [int]$WaitPid = 0,
    [switch]$Relaunch,
    [string]$ExpectedSha256 = '',
    [switch]$Clean,
    [switch]$Uninstall,
    [switch]$PurgeData,
    [string]$ReleaseBaseUrl = 'https://github.com/AiraCometes/umayado/releases/latest/download',
    [string]$AllowedSignersPath = '',
    [string[]]$PublicKeys = @(),
    [string]$InstallDir = '',
    [string]$DataDir = '',
    [switch]$SkipShortcut,
    [switch]$NonInteractive
)

$ErrorActionPreference = 'Stop'

# When a GUI launched from PowerShell 7 inherits its PSModulePath, Windows
# PowerShell 5.1 can miss its own Utility/Archive modules. Put $PSHOME first.
$SystemModulePath = Join-Path $PSHOME 'Modules'
$ModuleParts = @($env:PSModulePath -split ';' | Where-Object { $_ })
if ($ModuleParts.Count -eq 0 -or $ModuleParts[0].TrimEnd('\') -ine $SystemModulePath.TrimEnd('\')) {
    $ModuleParts = @($SystemModulePath) + @($ModuleParts | Where-Object { $_.TrimEnd('\') -ine $SystemModulePath.TrimEnd('\') })
    $env:PSModulePath = $ModuleParts -join ';'
}

# Keep this list in sync with .github/release/signing.pub. An empty list fails
# closed with NoTrustedKeys before anything is downloaded into an install dir.
$EmbeddedPublicKeys = @(
    'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJg3UoSFJuE3wbrkC+wqcLJ8wwLJ8jUgmOLQV9CQSmcF umayado-release-ssh'
    'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIK77HjnkWTDiQjFaDK0jqh6/tuWcfzsZA4U4g5VeQGQS umayado-release-app'
)

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
} catch {
    # PowerShell 7 on newer OS already negotiates TLS 1.2+.
}

$Namespace = 'umayado-release'
$AssetName = 'umayado-windows-x64.zip'
$SumsName = 'SHA256SUMS'
$SshSigName = 'SHA256SUMS.sshsig'

$LocalAppData = if ($env:LOCALAPPDATA) {
    $env:LOCALAPPDATA
} else {
    Join-Path $HOME 'AppData\Local'
}
if (-not $InstallDir) {
    $InstallDir = Join-Path $LocalAppData 'Programs\umayado'
}
if (-not $DataDir) {
    $DataDir = Join-Path $LocalAppData 'umayado'
}
$InstallDir = [IO.Path]::GetFullPath($InstallDir)
$DataDir = [IO.Path]::GetFullPath($DataDir)
$PrevDir = "$InstallDir.prev"
$ShortcutPath = if ($env:APPDATA) {
    Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Umayado.lnk'
} else {
    ''
}

function Assert-ReleaseBaseUrl([string]$Url) {
    if ($Url -match '^https://[^\s]+$') {
        return
    }
    if ($Url -match '^http://(127\.0\.0\.1|localhost)(:\d+)?/?[^\s]*$') {
        return
    }
    throw "ReleaseBaseUrl must be https:// (or local loopback for tests): $Url"
}

function Invoke-ReleaseDownload([string]$Name, [string]$Destination) {
    $url = $ReleaseBaseUrl.TrimEnd('/') + '/' + $Name
    try {
        Invoke-WebRequest -Uri $url -OutFile $Destination -UseBasicParsing -MaximumRedirection 10 -TimeoutSec 300
    } catch {
        throw "Failed to download $Name from $url : $($_.Exception.Message)"
    }
}

function Test-ProcessRunning([int]$ProcessId) {
    if ($ProcessId -le 0) {
        return $false
    }
    return [bool](Get-Process -Id $ProcessId -ErrorAction SilentlyContinue)
}

function Wait-ForProcessExit([int]$ProcessId, [int]$TimeoutSeconds) {
    if ($ProcessId -le 0) {
        return
    }
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Test-ProcessRunning $ProcessId) -and ((Get-Date) -lt $deadline)) {
        Start-Sleep -Milliseconds 100
    }
    if (Test-ProcessRunning $ProcessId) {
        Stop-Process -Id $ProcessId -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 250
    }
}

function Get-ProcessesUnder([string]$Directory) {
    if (-not $Directory -or -not (Test-Path -LiteralPath $Directory)) {
        return @()
    }
    $prefix = [IO.Path]::GetFullPath($Directory).TrimEnd('\') + '\'
    $found = @()
    foreach ($process in @(Get-Process -ErrorAction SilentlyContinue)) {
        try {
            $path = $process.Path
            if ($path -and $path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
                $found += $process
            }
        } catch {
            # A process owned by another user has no readable path; skip it.
        }
    }
    return $found
}

function Stop-InstalledProcesses([string]$Directory) {
    foreach ($process in @(Get-ProcessesUnder $Directory)) {
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
        try {
            Wait-Process -Id $process.Id -Timeout 5 -ErrorAction SilentlyContinue
        } catch {
        }
    }
}

function Read-TrustedKeyLines {
    $lines = @()
    if ($AllowedSignersPath) {
        if (-not (Test-Path -LiteralPath $AllowedSignersPath)) {
            throw "AllowedSignersPath not found: $AllowedSignersPath"
        }
        foreach ($raw in @(Get-Content -LiteralPath $AllowedSignersPath)) {
            $line = $raw.Trim()
            if (-not $line -or $line.StartsWith('#')) {
                continue
            }
            if ($line.StartsWith('ssh-ed25519 ')) {
                $lines += "$Namespace $line"
            } elseif ($line -match '^ssh-(ed25519|rsa|dss) ') {
                $lines += "$Namespace $line"
            } elseif ($line -match '^\S+\s+ssh-(ed25519|rsa|dss)\s+') {
                $lines += $line
            } else {
                throw "Unsupported public key line in AllowedSignersPath: $line"
            }
        }
    } else {
        foreach ($raw in @($EmbeddedPublicKeys + $PublicKeys)) {
            $line = [string]$raw
            $line = $line.Trim()
            if (-not $line -or $line.StartsWith('#')) {
                continue
            }
            if (-not $line.StartsWith('ssh-ed25519 ')) {
                throw "Trusted public key must be an ssh-ed25519 line: $line"
            }
            $lines += "$Namespace $line"
        }
    }
    if ($lines.Count -eq 0) {
        throw 'NoTrustedKeys: no trusted release signing key is configured.'
    }
    return $lines
}

function Assert-SshSignature {
    param([string]$SumsPath, [string]$SignaturePath, [string]$AllowedSignersFile)
    if (-not (Get-Command 'ssh-keygen' -ErrorAction SilentlyContinue)) {
        throw 'ssh-keygen was not found. Windows 10 1809+ and Windows 11 include OpenSSH.'
    }
    if (-not (Test-Path -LiteralPath $SignaturePath)) {
        throw "Signature file is missing: $SignaturePath"
    }
    $stdout = Join-Path $script:StageRoot 'ssh-verify.out'
    $stderr = Join-Path $script:StageRoot 'ssh-verify.err'
    $process = Start-Process -FilePath 'ssh-keygen' `
        -ArgumentList @(
            '-Y', 'verify',
            '-f', "`"$AllowedSignersFile`"",
            '-I', $Namespace,
            '-n', $Namespace,
            '-s', "`"$SignaturePath`""
        ) `
        -RedirectStandardInput $SumsPath `
        -RedirectStandardOutput $stdout `
        -RedirectStandardError $stderr `
        -NoNewWindow -Wait -PassThru
    if ($process.ExitCode -ne 0) {
        $detail = ''
        if (Test-Path -LiteralPath $stderr) {
            $detail = (Get-Content -LiteralPath $stderr -ErrorAction SilentlyContinue | Out-String).Trim()
        }
        throw "Signature verification failed (ssh-keygen exit $($process.ExitCode)): $detail"
    }
}

function Read-Sha256Sums([string]$Path) {
    $map = @{}
    $lineNumber = 0
    foreach ($raw in @(Get-Content -LiteralPath $Path)) {
        $lineNumber++
        $line = $raw.TrimEnd("`r")
        if ([string]::IsNullOrWhiteSpace($line)) {
            continue
        }
        if ($line -match '^([0-9A-Fa-f]{64}) [ *](.+)$') {
            $map[$Matches[2]] = $Matches[1].ToLowerInvariant()
        } else {
            throw "Malformed $SumsName line $lineNumber"
        }
    }
    return $map
}

function Assert-ZipHash {
    param([string]$ZipPath, [hashtable]$Sums, [string]$Expected)
    if (-not $Sums.ContainsKey($AssetName)) {
        throw "$SumsName does not list $AssetName"
    }
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $ZipPath).Hash.ToLowerInvariant()
    $fromSums = [string]$Sums[$AssetName]
    if ($actual -ne $fromSums) {
        throw "SHA-256 mismatch for $AssetName : expected $fromSums, got $actual"
    }
    if ($Expected) {
        $expectedValue = $Expected.Trim().ToLowerInvariant()
        if ($expectedValue -notmatch '^[0-9a-f]{64}$') {
            throw "ExpectedSha256 is not a 64-character hex digest: $Expected"
        }
        if ($actual -ne $expectedValue) {
            throw "SHA-256 mismatch for $AssetName against ExpectedSha256: expected $expectedValue, got $actual"
        }
    }
}

function Remove-ShortcutIfPresent {
    if (-not $SkipShortcut -and $ShortcutPath -and (Test-Path -LiteralPath $ShortcutPath)) {
        Remove-Item -LiteralPath $ShortcutPath -Force -ErrorAction SilentlyContinue
    }
}

function New-Shortcut {
    if ($SkipShortcut -or -not $ShortcutPath) {
        return
    }
    $folder = Split-Path -Parent $ShortcutPath
    if ($folder) {
        New-Item -ItemType Directory -Force -Path $folder | Out-Null
    }
    $target = Join-Path $InstallDir 'umayado-gui.exe'
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($ShortcutPath)
    $shortcut.TargetPath = $target
    $shortcut.WorkingDirectory = $InstallDir
    $shortcut.IconLocation = "$target,0"
    $shortcut.Description = 'Umayado'
    $shortcut.Save()
}

function Confirm-PurgeData([string]$Prompt) {
    if ($PurgeData) {
        return $true
    }
    if ($NonInteractive) {
        return $false
    }
    $answer = Read-Host "$Prompt Delete user data in $DataDir ? [y/N]"
    return ($answer -match '^(y|yes)$')
}

function Remove-TreeIfPresent([string]$Path) {
    if ($Path -and (Test-Path -LiteralPath $Path)) {
        Remove-Item -LiteralPath $Path -Recurse -Force
    }
}

function Test-PathWithin([string]$Path, [string]$Directory) {
    if (-not $Path -or -not $Directory) {
        return $false
    }
    try {
        $fullPath = [IO.Path]::GetFullPath($Path).TrimEnd('\')
        $fullDirectory = [IO.Path]::GetFullPath($Directory).TrimEnd('\')
    } catch {
        return $false
    }
    if ($fullPath.Equals($fullDirectory, [StringComparison]::OrdinalIgnoreCase)) {
        return $true
    }
    return $fullPath.StartsWith($fullDirectory + '\', [StringComparison]::OrdinalIgnoreCase)
}

function Clear-InstallDirWorkingDirectory([string]$Directory) {
    $locationPath = ''
    try {
        $locationPath = (Get-Location).Path
    } catch {
    }
    $processCwd = ''
    try {
        $processCwd = [Environment]::CurrentDirectory
    } catch {
    }
    if (-not (Test-PathWithin $locationPath $Directory) -and -not (Test-PathWithin $processCwd $Directory)) {
        return
    }
    $safeDir = [IO.Path]::GetTempPath()
    # PowerShell 5.1's Set-Location does not update the Win32 process CWD, so set both.
    [Environment]::CurrentDirectory = $safeDir
    Set-Location -LiteralPath $safeDir
}

function Save-SelfInto([string]$DestinationDir, [hashtable]$Sums, [string]$SelfCopy) {
    $destination = Join-Path $DestinationDir 'install.ps1'
    if (Test-Path -LiteralPath $destination) {
        return
    }
    if ($SelfCopy -and (Test-Path -LiteralPath $SelfCopy)) {
        Copy-Item -LiteralPath $SelfCopy -Destination $destination -Force
        return
    }
    if (-not $Sums.ContainsKey('install.ps1')) {
        throw "$SumsName does not list install.ps1 and no running install.ps1 is available"
    }
    $download = Join-Path $script:StageRoot 'downloaded-install.ps1'
    Invoke-ReleaseDownload 'install.ps1' $download
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $download).Hash.ToLowerInvariant()
    $expected = [string]$Sums['install.ps1']
    if ($actual -ne $expected) {
        throw "SHA-256 mismatch for install.ps1 : expected $expected, got $actual"
    }
    Copy-Item -LiteralPath $download -Destination $destination -Force
}

function Install-Umayado {
    Assert-ReleaseBaseUrl $ReleaseBaseUrl

    $stageRoot = Join-Path ([IO.Path]::GetTempPath()) ('umayado-install-' + [guid]::NewGuid().ToString('N'))
    $script:StageRoot = $stageRoot
    New-Item -ItemType Directory -Force -Path $stageRoot | Out-Null
    $selfCopy = Join-Path $stageRoot 'running-install.ps1'
    if ($PSCommandPath -and (Test-Path -LiteralPath $PSCommandPath)) {
        Copy-Item -LiteralPath $PSCommandPath -Destination $selfCopy -Force
    }

    try {
        $sumsPath = Join-Path $stageRoot $SumsName
        $sigPath = Join-Path $stageRoot $SshSigName
        $zipPath = Join-Path $stageRoot $AssetName

        Invoke-ReleaseDownload $SumsName $sumsPath
        Invoke-ReleaseDownload $SshSigName $sigPath
        Invoke-ReleaseDownload $AssetName $zipPath

        $keyLines = @(Read-TrustedKeyLines)
        $allowed = Join-Path $stageRoot 'allowed_signers'
        Set-Content -LiteralPath $allowed -Value $keyLines -Encoding ASCII
        Assert-SshSignature -SumsPath $sumsPath -SignaturePath $sigPath -AllowedSignersFile $allowed

        $sums = Read-Sha256Sums $sumsPath
        Assert-ZipHash -ZipPath $zipPath -Sums $sums -Expected $ExpectedSha256

        $extractRoot = Join-Path $stageRoot 'extracted'
        Expand-Archive -LiteralPath $zipPath -DestinationPath $extractRoot -Force
        $sourceDir = $extractRoot
        if (-not (Test-Path -LiteralPath (Join-Path $sourceDir 'umayado-gui.exe'))) {
            $children = @(Get-ChildItem -LiteralPath $extractRoot -Directory)
            if ($children.Count -eq 1 -and (Test-Path -LiteralPath (Join-Path $children[0].FullName 'umayado-gui.exe'))) {
                $sourceDir = $children[0].FullName
            } else {
                throw "umayado-gui.exe was not found in $AssetName"
            }
        }
        if (-not (Test-Path -LiteralPath (Join-Path $sourceDir 'umayado.exe'))) {
            throw "umayado.exe was not found in $AssetName"
        }

        $shouldPurgeData = $false
        if ($Clean) {
            if (Confirm-PurgeData 'Clean reinstall can also remove user data.') {
                $shouldPurgeData = $true
            }
        }
        if ($Update -or $Clean -or (Test-Path -LiteralPath $InstallDir) -or (Test-ProcessRunning $WaitPid)) {
            Wait-ForProcessExit $WaitPid 20
            Stop-InstalledProcesses $InstallDir
        }

        Clear-InstallDirWorkingDirectory $InstallDir
        $hadExisting = Test-Path -LiteralPath $InstallDir
        if ($hadExisting) {
            Remove-TreeIfPresent $PrevDir
            Move-Item -LiteralPath $InstallDir -Destination $PrevDir
        }

        try {
            if ($env:UMAYADO_INSTALL_TEST_FAIL_SWAP -eq '1') {
                throw 'injected swap failure for tests'
            }
            $parent = Split-Path -Parent $InstallDir
            if ($parent) {
                New-Item -ItemType Directory -Force -Path $parent | Out-Null
            }
            Copy-Item -LiteralPath $sourceDir -Destination $InstallDir -Recurse -Force
            Save-SelfInto $InstallDir $sums $selfCopy
            if ($env:UMAYADO_INSTALL_TEST_FAIL_SHORTCUT -eq '1') {
                throw 'injected shortcut failure for tests'
            }
            New-Shortcut
        } catch {
            Remove-TreeIfPresent $InstallDir
            if ($hadExisting -and (Test-Path -LiteralPath $PrevDir)) {
                Move-Item -LiteralPath $PrevDir -Destination $InstallDir
            }
            throw "Install failed; restored the previous installation: $($_.Exception.Message)"
        }

        Remove-TreeIfPresent $PrevDir
        if ($shouldPurgeData) {
            Stop-InstalledProcesses $DataDir
            Remove-TreeIfPresent $DataDir
        }
        Write-Host "Installed Umayado to $InstallDir"

        if ($Relaunch) {
            $exe = Join-Path $InstallDir 'umayado-gui.exe'
            Start-Process -FilePath $exe -WorkingDirectory $InstallDir | Out-Null
        }
    } finally {
        Remove-TreeIfPresent $stageRoot
    }
}

function Uninstall-Umayado {
    if ($WaitPid -gt 0) {
        Wait-ForProcessExit $WaitPid 10
    }
    Stop-InstalledProcesses $InstallDir
    Clear-InstallDirWorkingDirectory $InstallDir
    Remove-TreeIfPresent $InstallDir
    Remove-TreeIfPresent $PrevDir
    Remove-ShortcutIfPresent

    $removeData = Confirm-PurgeData 'Uninstall keeps user data by default.'
    if ($removeData) {
        Stop-InstalledProcesses $DataDir
        Remove-TreeIfPresent $DataDir
        Write-Host "Removed Umayado and user data at $DataDir"
    } else {
        Write-Host "Removed Umayado. User data remains at $DataDir"
    }
}

if ($Clean -and $Uninstall) {
    throw '-Clean and -Uninstall cannot be used together.'
}

try {
    if ($Uninstall) {
        Uninstall-Umayado
    } else {
        Install-Umayado
    }
} catch {
    [Console]::Error.WriteLine("umayado installer: $($_.Exception.Message)")
    throw
}
