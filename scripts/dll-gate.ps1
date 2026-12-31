#Requires -Version 7
<#
.SYNOPSIS
Verifies that every PE file in the staged Windows release imports only
bundled speech.cpp DLLs or an explicit allowlist of Windows OS DLLs.

.DESCRIPTION
Checks that runtimes/speech-cpp contains speech.cpp 0.20.3's 12 CPU DLLs,
that ggml-vulkan.dll is absent, and runs dumpbin /dependents (including delay
load imports) on every .exe and .dll under the staged directory.
#>
[CmdletBinding()]
param(
    [string]$StageDir = ''
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
if (-not $StageDir) {
    if ($env:UMAYADO_STAGE_DIR) {
        $StageDir = $env:UMAYADO_STAGE_DIR
    } else {
        $StageDir = Join-Path $RepoRoot 'target/release-stage'
    }
}
if (-not (Test-Path -LiteralPath $StageDir -PathType Container)) {
    throw "Stage directory not found: $StageDir"
}
$StageDir = (Resolve-Path -LiteralPath $StageDir).Path

$RequiredDlls = @(
    'speech.dll',
    'ggml.dll',
    'ggml-base.dll',
    'ggml-cpu-x64.dll',
    'ggml-cpu-sse42.dll',
    'ggml-cpu-sandybridge.dll',
    'ggml-cpu-haswell.dll',
    'ggml-cpu-skylakex.dll',
    'ggml-cpu-cannonlake.dll',
    'ggml-cpu-cascadelake.dll',
    'ggml-cpu-icelake.dll',
    'ggml-cpu-alderlake.dll'
)

# Calibrated from the actual dumpbin /dependents output of the staged
# umayado.exe, umayado-gui.exe, and speech.cpp 0.20.3 CPU DLLs.
$SystemDllAllowlist = @(
    'advapi32.dll',
    'api-ms-win-core-handle-l1-1-0.dll',
    'api-ms-win-core-synch-l1-2-0.dll',
    'bcryptprimitives.dll',
    'combase.dll',
    'dwmapi.dll',
    'gdi32.dll',
    'imm32.dll',
    'iphlpapi.dll',
    'kernel32.dll',
    'mfplat.dll',
    'mfreadwrite.dll',
    'ntdll.dll',
    'ole32.dll',
    'oleaut32.dll',
    'propsys.dll',
    'shell32.dll',
    'shlwapi.dll',
    'uiautomationcore.dll',
    'user32.dll',
    'uxtheme.dll',
    'ws2_32.dll'
)

$ForbiddenDlls = @(
    @{ Pattern = '^vulkan-1\.dll$'; Reason = 'Vulkan loader' },
    @{ Pattern = '^ggml-vulkan\.dll$'; Reason = 'Vulkan runtime' },
    @{ Pattern = '^vcruntime140.*\.dll$'; Reason = 'VC++ runtime' },
    @{ Pattern = '^msvcp140.*\.dll$'; Reason = 'VC++ runtime' },
    @{ Pattern = '^concrt140\.dll$'; Reason = 'VC++ concurrency runtime' },
    @{ Pattern = '^vcomp140\.dll$'; Reason = 'OpenMP runtime' },
    @{ Pattern = '^libomp.*\.dll$'; Reason = 'OpenMP runtime' }
)

function Resolve-Dumpbin {
    $vswhere = $null
    $programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    if ($programFilesX86) {
        $candidate = Join-Path $programFilesX86 'Microsoft Visual Studio\Installer\vswhere.exe'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $vswhere = $candidate
        }
    }
    if (-not $vswhere) {
        $command = Get-Command 'vswhere.exe' -ErrorAction SilentlyContinue
        if ($command) { $vswhere = $command.Source }
    }
    if ($vswhere) {
        $installPath = (& $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null | Select-Object -First 1)
        if ($installPath) {
            $msvcRoot = Join-Path ([string]$installPath).Trim() 'VC\Tools\MSVC'
            if (Test-Path -LiteralPath $msvcRoot -PathType Container) {
                foreach ($version in @(Get-ChildItem -LiteralPath $msvcRoot -Directory | Sort-Object Name -Descending)) {
                    $candidate = Join-Path $version.FullName 'bin\Hostx64\x64\dumpbin.exe'
                    if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                        return $candidate
                    }
                }
            }
        }
    }
    $onPath = Get-Command 'dumpbin.exe' -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    throw 'dumpbin.exe was not found via vswhere.exe or PATH.'
}

function Get-PeDependencies {
    param(
        [string]$Dumpbin,
        [string]$FilePath
    )
    $output = & $Dumpbin '/nologo' '/dependents' $FilePath 2>&1
    $code = $LASTEXITCODE
    if ($code -ne 0) {
        throw "dumpbin failed for $FilePath ($code): $($output | Out-String)"
    }
    $dependencies = [System.Collections.Generic.List[string]]::new()
    foreach ($raw in @($output)) {
        $line = ([string]$raw).Trim()
        if ($line -match '^([A-Za-z0-9_.-]+\.(?:dll|DLL))$') {
            $dependencies.Add($Matches[1])
        }
    }
    return $dependencies.ToArray()
}

$errors = [System.Collections.Generic.List[string]]::new()
$runtimeDir = Join-Path $StageDir 'runtimes\speech-cpp'
foreach ($dll in $RequiredDlls) {
    $candidate = Join-Path $runtimeDir $dll
    if (-not (Test-Path -LiteralPath $candidate -PathType Leaf)) {
        $errors.Add("missing required runtime DLL: runtimes/speech-cpp/$dll")
    }
}

$allFiles = @(Get-ChildItem -LiteralPath $StageDir -Recurse -File -Force)
foreach ($file in $allFiles) {
    if ($file.Name -ieq 'ggml-vulkan.dll') {
        $relative = [IO.Path]::GetRelativePath($StageDir, $file.FullName).Replace('\', '/')
        $errors.Add("forbidden DLL is present: $relative")
    }
}

$stagedDlls = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($file in $allFiles) {
    if ($file.Extension -ieq '.dll') {
        [void]$stagedDlls.Add($file.Name)
    }
}
$systemDlls = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($dll in $SystemDllAllowlist) {
    [void]$systemDlls.Add($dll)
}

$dumpbin = Resolve-Dumpbin
$peFiles = @($allFiles | Where-Object { $_.Extension -ieq '.exe' -or $_.Extension -ieq '.dll' } | Sort-Object FullName)
if ($peFiles.Count -eq 0) {
    $errors.Add('no PE files found in stage directory')
}

foreach ($file in $peFiles) {
    $relative = [IO.Path]::GetRelativePath($StageDir, $file.FullName).Replace('\', '/')
    try {
        $dependencies = @(Get-PeDependencies -Dumpbin $dumpbin -FilePath $file.FullName)
    } catch {
        $errors.Add("${relative}: $($_.Exception.Message)")
        continue
    }
    if ($dependencies.Count -eq 0) {
        $errors.Add("${relative}: dumpbin reported no dependencies")
        continue
    }
    foreach ($dependency in $dependencies) {
        $forbidden = $null
        foreach ($rule in $ForbiddenDlls) {
            if ($dependency -imatch $rule.Pattern) {
                $forbidden = $rule.Reason
                break
            }
        }
        if ($forbidden) {
            $errors.Add("${relative}: forbidden dependency $dependency ($forbidden)")
            continue
        }
        if ($stagedDlls.Contains($dependency) -or $systemDlls.Contains($dependency)) {
            continue
        }
        $errors.Add("${relative}: dependency not in OS allowlist or staged DLLs: $dependency")
    }
    Write-Host ("dll-gate: {0} -> {1}" -f $relative, ($dependencies -join ', '))
}

if ($errors.Count -gt 0) {
    foreach ($failure in $errors) {
        [Console]::Error.WriteLine("dll-gate: FAIL $failure")
    }
    exit 1
}

Write-Host ("dll-gate: OK ({0} PE files checked, {1} runtime DLLs present, ggml-vulkan.dll absent)" -f $peFiles.Count, $RequiredDlls.Count)
