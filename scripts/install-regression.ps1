#Requires -Version 5.1
<#
Regression tests for scripts/install.ps1 on Windows.

Covers the in-app update path that runs <InstallDir>\install.ps1 itself, where
the running script's parent directory is moved to <InstallDir>.prev before the
swap, plus the irm | iex path where PSCommandPath is empty.
#>
[CmdletBinding()]
param(
    [string]$InstallerSource = '',
    [string]$ReceiptPath = ''
)

$ErrorActionPreference = 'Stop'

if (-not $InstallerSource) {
    $scriptDir = if ($PSScriptRoot) { $PSScriptRoot } else { Split-Path -Parent $MyInvocation.MyCommand.Path }
    $InstallerSource = Join-Path $scriptDir 'install.ps1'
}

$SystemModulePath = Join-Path $PSHOME 'Modules'
$ModuleParts = @($env:PSModulePath -split ';' | Where-Object { $_ })
if ($ModuleParts.Count -eq 0 -or $ModuleParts[0].TrimEnd('\') -ine $SystemModulePath.TrimEnd('\')) {
    $ModuleParts = @($SystemModulePath) + @($ModuleParts | Where-Object { $_.TrimEnd('\') -ine $SystemModulePath.TrimEnd('\') })
    $env:PSModulePath = $ModuleParts -join ';'
}

$script:ReceiptPath = $ReceiptPath
$script:InstallerSource = (Resolve-Path -LiteralPath $InstallerSource).Path
$script:HostExe = (Get-Process -Id $PID).Path
$script:Work = Join-Path ([IO.Path]::GetTempPath()) ('umayado-inst-regression-' + [guid]::NewGuid().ToString('N'))
$script:Serve = Join-Path $script:Work 'release'
$script:AppData = Join-Path $script:Work 'appdata'
$script:InstallDir = Join-Path $script:Work 'install'
$script:DataDir = Join-Path $script:Work 'data'
$script:Server = $null

function Write-Log([string]$Message) {
    Write-Host $Message
    if ($script:ReceiptPath) {
        Add-Content -LiteralPath $script:ReceiptPath -Value $Message -Encoding UTF8
    }
}

function Assert-True([bool]$Condition, [string]$Message) {
    if (-not $Condition) {
        throw "FAIL: $Message"
    }
    Write-Log "OK: $Message"
}

function Assert-Ok($Result, [string]$Message) {
    if ($Result.ExitCode -ne 0) {
        throw "FAIL: expected success ($Message) got exit $($Result.ExitCode)`n$($Result.Output)"
    }
    Write-Log "OK: $Message"
}

function Assert-Rejected($Result, [string]$Message) {
    if ($Result.ExitCode -eq 0) {
        throw "FAIL: expected rejection ($Message) but exit was 0`n$($Result.Output)"
    }
    Write-Log "OK: $Message"
}

function Read-Text([string]$Path) {
    return (Get-Content -LiteralPath $Path -Raw -ErrorAction Stop)
}

function Get-Hash([string]$Path) {
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Quote-WinArgument([string]$Value) {
    if ($Value -eq '') {
        return '""'
    }
    if ($Value -match '[\s"]') {
        return '"' + ($Value -replace '"', '\"') + '"'
    }
    return $Value
}

function Invoke-Process {
    param([string]$FilePath, [string[]]$Arguments, [string]$WorkingDirectory = '')
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $FilePath
    $info.Arguments = (@($Arguments | ForEach-Object { Quote-WinArgument $_ }) -join ' ')
    if ($WorkingDirectory) {
        $info.WorkingDirectory = $WorkingDirectory
    }
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $process = [System.Diagnostics.Process]::Start($info)
    $stdout = $process.StandardOutput.ReadToEndAsync()
    $stderr = $process.StandardError.ReadToEndAsync()
    $process.WaitForExit()
    return [pscustomobject]@{ ExitCode = $process.ExitCode; Output = ($stdout.Result + $stderr.Result) }
}

function Resolve-HostExe([string]$Name) {
    $command = Get-Command $Name -ErrorAction SilentlyContinue
    if (-not $command) {
        throw "Required PowerShell host was not found: $Name"
    }
    return $command.Source
}

function Invoke-Installer {
    param(
        [string[]]$Arguments,
        [string]$ScriptPath = $script:InstallerSource,
        [string]$WorkingDirectory = ''
    )
    $previous = (Get-Location).Path
    $previousEap = $ErrorActionPreference
    try {
        if ($WorkingDirectory) {
            Set-Location -LiteralPath $WorkingDirectory
        }
        $ErrorActionPreference = 'Continue'
        $output = & $script:HostExe -NoProfile -ExecutionPolicy Bypass -File $ScriptPath @Arguments 2>&1
        $exitCode = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previousEap
        Set-Location -LiteralPath $previous
    }
    return [pscustomobject]@{
        ExitCode = $exitCode
        Output = ($output | Out-String)
    }
}

function Quote-Single([string]$Value) {
    return "'" + $Value.Replace("'", "''") + "'"
}

function Invoke-InstallerFromMemory {
    param(
        [string[]]$Arguments,
        [string]$ContentPath = $script:InstallerSource
    )
    $quotedArgs = @()
    foreach ($arg in $Arguments) {
        if ($arg.StartsWith('-')) {
            $quotedArgs += $arg
        } else {
            $quotedArgs += (Quote-Single $arg)
        }
    }
    $command = "& ([scriptblock]::Create([IO.File]::ReadAllText($(Quote-Single $ContentPath)))) " + ($quotedArgs -join ' ')
    $previousEap = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $output = & $script:HostExe -NoProfile -ExecutionPolicy Bypass -Command $command 2>&1
        $exitCode = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previousEap
    }
    return [pscustomobject]@{
        ExitCode = $exitCode
        Output = ($output | Out-String)
    }
}

function Invoke-InstalledInstaller([string[]]$Arguments) {
    $installedScript = Join-Path $script:InstallDir 'install.ps1'
    return Invoke-Installer -Arguments $Arguments -ScriptPath $installedScript
}

function New-ReleaseZip {
    param(
        [string]$Version,
        [string]$InstallScriptContent = ''
    )
    $stage = Join-Path $script:Work ('src-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    try {
        Set-Content -LiteralPath (Join-Path $stage 'umayado-gui.exe') -Value "$Version-gui" -NoNewline
        Set-Content -LiteralPath (Join-Path $stage 'umayado.exe') -Value "$Version-worker" -NoNewline
        if ($InstallScriptContent) {
            Set-Content -LiteralPath (Join-Path $stage 'install.ps1') -Value $InstallScriptContent -NoNewline
        }
        $zip = Join-Path $script:Serve 'umayado-windows-x64.zip'
        if (Test-Path -LiteralPath $zip) {
            Remove-Item -LiteralPath $zip -Force
        }
        Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -Force
        return (Get-Hash $zip)
    } finally {
        Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
    }
}

function Publish-Sums {
    param([string[]]$ExtraLines = @())
    $zipHash = Get-Hash (Join-Path $script:Serve 'umayado-windows-x64.zip')
    $lines = @("$zipHash  umayado-windows-x64.zip") + $ExtraLines
    $sums = Join-Path $script:Serve 'SHA256SUMS'
    Set-Content -LiteralPath $sums -Value ($lines -join "`n") -Encoding ASCII
    $sig = "$sums.sig"
    if (Test-Path -LiteralPath $sig) {
        Remove-Item -LiteralPath $sig -Force
    }
    $sign = Invoke-Process -FilePath 'ssh-keygen' -Arguments @(
        '-Y', 'sign',
        '-f', $script:Key,
        '-n', 'umayado-release',
        $sums
    )
    if ($sign.ExitCode -ne 0) {
        throw "ssh-keygen -Y sign failed: $($sign.Output)"
    }
    $signed = $sums + '.sig'
    if (-not (Test-Path -LiteralPath $signed)) {
        throw "ssh-keygen did not create $signed"
    }
    Move-Item -LiteralPath $signed -Destination (Join-Path $script:Serve 'SHA256SUMS.sig') -Force
}

function Remove-RogueInstallScript {
    $rogue = Join-Path $script:Serve 'install.ps1'
    if (Test-Path -LiteralPath $rogue) {
        Remove-Item -LiteralPath $rogue -Force
    }
}

function Base-Args {
    param([string]$InstallDir = $script:InstallDir, [string]$DataDir = $script:DataDir)
    return @(
        '-InstallDir', $InstallDir,
        '-DataDir', $DataDir,
        '-AllowedSignersPath', $script:Pub,
        '-ReleaseBaseUrl', $script:BaseUrl,
        '-SkipShortcut',
        '-NonInteractive'
    )
}

$port = 0
try {
    New-Item -ItemType Directory -Force -Path $script:Work, $script:Serve, $script:AppData, $script:DataDir | Out-Null
    $script:Key = Join-Path $script:Work 'id_ed25519'
    $script:Pub = "$($script:Key).pub"

    Write-Log "=== install.ps1 regression host: PowerShell $($PSVersionTable.PSVersion) ($($PSVersionTable.PSEdition)) ==="
    $keygen = Invoke-Process -FilePath 'ssh-keygen' -Arguments @(
        '-q', '-t', 'ed25519', '-N', '',
        '-f', $script:Key,
        '-C', 'umayado-release'
    )
    if ($keygen.ExitCode -ne 0) {
        throw "failed to generate test Ed25519 keypair: $($keygen.Output)"
    }
    Write-Log 'OK: generated unencrypted test Ed25519 keypair'

    $probe = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $probe.Start()
    $port = $probe.LocalEndpoint.Port
    $probe.Stop()
    $script:Server = Start-Process -FilePath 'python' -ArgumentList @('-m', 'http.server', "$port", '--bind', '127.0.0.1', '--directory', $script:Serve) -PassThru -WindowStyle Hidden
    $ready = $false
    for ($attempt = 0; $attempt -lt 60; $attempt++) {
        try {
            $client = New-Object System.Net.Sockets.TcpClient
            $client.Connect('127.0.0.1', $port)
            $client.Close()
            $ready = $true
            break
        } catch {
            Start-Sleep -Milliseconds 100
        }
    }
    if (-not $ready) {
        throw 'local HTTP server did not become ready'
    }
    $script:BaseUrl = "http://127.0.0.1:$port"
    Write-Log "OK: local HTTP server ready on $port"

    # Case 1: fresh install v1 from source, ZIP omits install.ps1 and server has no /install.ps1.
    Remove-RogueInstallScript
    [void](New-ReleaseZip -Version 'v1')
    Publish-Sums
    $r = Invoke-Installer -Arguments (Base-Args)
    Assert-Ok $r 'fresh v1 install exits 0'
    Assert-True ((Read-Text (Join-Path $script:InstallDir 'umayado-gui.exe')) -eq 'v1-gui') 'fresh install placed v1 files'
    $v1ScriptPath = Join-Path $script:InstallDir 'install.ps1'
    Assert-True (Test-Path -LiteralPath $v1ScriptPath) 'fresh install wrote install.ps1'
    $v1ScriptHash = Get-Hash $v1ScriptPath
    Assert-True ($v1ScriptHash -eq (Get-Hash $script:InstallerSource)) 'installed install.ps1 matches the running source script'
    $v1ScriptText = Read-Text $v1ScriptPath

    # Case 2: real in-app update path runs $InstallDir\install.ps1 from inside $InstallDir.
    # The ZIP omits install.ps1 and HTTP has no /install.ps1 (would be 404).
    Remove-RogueInstallScript
    [void](New-ReleaseZip -Version 'v2')
    Publish-Sums
    $r = Invoke-InstalledInstaller -Arguments ((Base-Args) + @('-Update'))
    Assert-Ok $r 'update from installed $InstallDir\install.ps1 succeeds without HTTP install.ps1'
    Assert-True ((Read-Text (Join-Path $script:InstallDir 'umayado-gui.exe')) -eq 'v2-gui') 'in-app update swapped in v2 files'
    Assert-True ((Get-Hash (Join-Path $script:InstallDir 'install.ps1')) -eq $v1ScriptHash) 'in-app update preserved the running install.ps1 snapshot'
    Assert-True (-not (Test-Path -LiteralPath "$($script:InstallDir).prev")) 'successful in-app update cleaned up .prev'

    # Case 3: rogue unverified HTTP install.ps1 must not overwrite the running snapshot.
    $roguePath = Join-Path $script:Serve 'install.ps1'
    Set-Content -LiteralPath $roguePath -Value '# ROGUE-UNVERIFIED-INSTALL-SCRIPT' -NoNewline
    [void](New-ReleaseZip -Version 'v3')
    Publish-Sums
    $r = Invoke-InstalledInstaller -Arguments ((Base-Args) + @('-Update'))
    Assert-Ok $r 'in-app update succeeds while rogue HTTP install.ps1 is served'
    Assert-True ((Read-Text (Join-Path $script:InstallDir 'umayado-gui.exe')) -eq 'v3-gui') 'update installed v3 files despite rogue HTTP install.ps1'
    $afterRogueHash = Get-Hash (Join-Path $script:InstallDir 'install.ps1')
    Assert-True ($afterRogueHash -eq $v1ScriptHash) 'running snapshot was preserved instead of rogue HTTP install.ps1'
    Assert-True ((Read-Text (Join-Path $script:InstallDir 'install.ps1')) -notlike '*ROGUE-UNVERIFIED*') 'installed install.ps1 does not contain rogue content'

    Remove-RogueInstallScript

    # Case 4: simulated irm | iex (no PSCommandPath) with no install.ps1 in the ZIP must reject.
    [void](New-ReleaseZip -Version 'v4')
    Publish-Sums -ExtraLines @(('0' * 64) + '  install.ps1')
    $r = Invoke-InstallerFromMemory -Arguments ((Base-Args) + @('-Update'))
    Assert-Rejected $r 'memory invocation rejects a missing install.ps1 with no ZIP copy and no running snapshot'
    Assert-True ($r.Output -like '*install.ps1 is missing from umayado-windows-x64.zip*') 'rejection explains install.ps1 is missing from the ZIP and snapshot'
    Assert-True ((Read-Text (Join-Path $script:InstallDir 'umayado-gui.exe')) -eq 'v3-gui') 'rejected memory update restored v3 install'
    Assert-True ((Get-Hash (Join-Path $script:InstallDir 'install.ps1')) -eq $v1ScriptHash) 'rejected memory update did not save a fallback script'
    Assert-True (-not (Test-Path -LiteralPath "$($script:InstallDir).prev")) 'rejected memory update restored .prev'

    # Case 5: tampered SHA256SUMS after signing must fail signature verification and roll back.
    [void](New-ReleaseZip -Version 'v5')
    Publish-Sums
    $sumsPath = Join-Path $script:Serve 'SHA256SUMS'
    $originalSums = Read-Text $sumsPath
    Set-Content -LiteralPath $sumsPath -Value ($originalSums + "# tampered`n") -Encoding ASCII -NoNewline
    $r = Invoke-InstalledInstaller -Arguments ((Base-Args) + @('-Update'))
    Assert-Rejected $r 'tampered SHA256SUMS is rejected by ssh-keygen -Y verify'
    Assert-True ($r.Output -like '*Signature verification failed*') 'rejection reports signature verification failure'
    Assert-True ((Read-Text (Join-Path $script:InstallDir 'umayado-gui.exe')) -eq 'v3-gui') 'tampered update restored v3 install'
    Assert-True ((Get-Hash (Join-Path $script:InstallDir 'install.ps1')) -eq $v1ScriptHash) 'tampered update preserved install.ps1'
    Assert-True (-not (Test-Path -LiteralPath "$($script:InstallDir).prev")) 'tampered update restored .prev'

    # Case 6: simulated irm | iex fresh install gets install.ps1 from the verified ZIP.
    $installDir2 = Join-Path $script:Work 'install2'
    $dataDir2 = Join-Path $script:Work 'data2'
    New-Item -ItemType Directory -Force -Path $dataDir2 | Out-Null
    $memoryZipScript = "# ZIP-INSTALL-SCRIPT-FOR-MEMORY`nWrite-Output 'zip'`n"
    [void](New-ReleaseZip -Version 'v6' -InstallScriptContent $memoryZipScript)
    Publish-Sums
    $r = Invoke-InstallerFromMemory -Arguments (Base-Args -InstallDir $installDir2 -DataDir $dataDir2)
    Assert-Ok $r 'memory invocation installs with install.ps1 from the verified ZIP'
    Assert-True ((Read-Text (Join-Path $installDir2 'umayado-gui.exe')) -eq 'v6-gui') 'memory invocation installed v6 files'
    Assert-True ((Read-Text (Join-Path $installDir2 'install.ps1')) -eq $memoryZipScript) 'memory invocation saved the ZIP install.ps1'

    # Case 7: key rotation path, ZIP contains a newer install.ps1 and it wins over the running snapshot.
    $zipScript = "# ZIP-INSTALL-SCRIPT-v7`nWrite-Output 'rotated'`n"
    [void](New-ReleaseZip -Version 'v7' -InstallScriptContent $zipScript)
    Publish-Sums
    $r = Invoke-InstalledInstaller -Arguments ((Base-Args) + @('-Update'))
    Assert-Ok $r 'update with newer install.ps1 in ZIP exits 0'
    Assert-True ((Read-Text (Join-Path $script:InstallDir 'umayado-gui.exe')) -eq 'v7-gui') 'update installed v7 files'
    Assert-True ((Read-Text (Join-Path $script:InstallDir 'install.ps1')) -eq $zipScript) 'verified ZIP install.ps1 replaced the running snapshot for key rotation'
    Assert-True (-not (Test-Path -LiteralPath "$($script:InstallDir).prev")) 'key-rotation update cleaned up .prev'

    # Case 8: in-app update and uninstall launched with WorkingDirectory = $InstallDir
    # (as the Start Menu shortcut does) must release the OS CWD handle on InstallDir
    # before Move-Item or Remove-Item touches it. Cover Windows PowerShell 5.1 and pwsh.
    $cwdHosts = @(
        @{ Name = 'Windows PowerShell 5.1'; Exe = (Resolve-HostExe 'powershell.exe') },
        @{ Name = 'PowerShell 7'; Exe = (Resolve-HostExe 'pwsh') }
    )
    foreach ($hostEntry in $cwdHosts) {
        $slug = $hostEntry.Name -replace '[^A-Za-z0-9]', ''
        $cwdInstallDir = Join-Path $script:Work "install-cwd-$slug"
        $cwdDataDir = Join-Path $script:Work "data-cwd-$slug"
        New-Item -ItemType Directory -Force -Path $cwdDataDir | Out-Null
        Remove-RogueInstallScript
        [void](New-ReleaseZip -Version 'v1')
        Publish-Sums
        $cwdArgs = Base-Args -InstallDir $cwdInstallDir -DataDir $cwdDataDir
        $r = Invoke-Installer -Arguments $cwdArgs
        Assert-Ok $r "cwd regression $($hostEntry.Name) setup fresh install exits 0"
        $cwdScript = Join-Path $cwdInstallDir 'install.ps1'
        Assert-True (Test-Path -LiteralPath $cwdScript) "cwd regression $($hostEntry.Name) installed install.ps1"

        [void](New-ReleaseZip -Version 'v2')
        Publish-Sums
        $updateArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $cwdScript) + $cwdArgs + @('-Update')
        $r = Invoke-Process -FilePath $hostEntry.Exe -Arguments $updateArgs -WorkingDirectory $cwdInstallDir
        Assert-Ok $r "cwd regression $($hostEntry.Name) -Update with WorkingDirectory=InstallDir exits 0"
        Assert-True ((Read-Text (Join-Path $cwdInstallDir 'umayado-gui.exe')) -eq 'v2-gui') "cwd regression $($hostEntry.Name) updated to v2"
        Assert-True (-not (Test-Path -LiteralPath "$cwdInstallDir.prev")) "cwd regression $($hostEntry.Name) cleaned up .prev"

        $uninstallArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $cwdScript) + $cwdArgs + @('-Uninstall')
        $r = Invoke-Process -FilePath $hostEntry.Exe -Arguments $uninstallArgs -WorkingDirectory $cwdInstallDir
        Assert-Ok $r "cwd regression $($hostEntry.Name) -Uninstall with WorkingDirectory=InstallDir exits 0"
        Assert-True (-not (Test-Path -LiteralPath $cwdInstallDir)) "cwd regression $($hostEntry.Name) removed InstallDir"
        Assert-True (-not (Test-Path -LiteralPath "$cwdInstallDir.prev")) "cwd regression $($hostEntry.Name) removed .prev"
    }

    Write-Log "ALL INSTALLER REGRESSION TESTS PASSED ($($PSVersionTable.PSVersion) $($PSVersionTable.PSEdition))"
} finally {
    if ($script:Server -and -not $script:Server.HasExited) {
        Stop-Process -Id $script:Server.Id -Force -ErrorAction SilentlyContinue
    }
    Start-Sleep -Milliseconds 200
    if (Test-Path -LiteralPath $script:Work) {
        Remove-Item -LiteralPath $script:Work -Recurse -Force -ErrorAction SilentlyContinue
    }
}
