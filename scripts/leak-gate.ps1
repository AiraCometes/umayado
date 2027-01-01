#Requires -Version 7
<#
.SYNOPSIS
Verifies that the staged Windows release contains only allowlisted files,
has no secrets, and has no PDB or local-path leaks in shipped PE files.

.DESCRIPTION
1. Compares every file under -StageDir against an exact relative-path
   allowlist and fails on missing or unexpected files.
2. Runs gitleaks over the staged directory (default rules, no path allowlist)
   and fails on any secret finding.
3. Scans every staged .exe for CodeView RSDS signatures, .pdb references,
   and local or CI workspace path fragments in UTF-8/ASCII, plus UTF-16LE
   variants of the local workspace path prefixes.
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

$TopLevelFiles = @(
    'umayado-gui.exe',
    'umayado.exe',
    'install.ps1',
    'THIRD_PARTY_LICENSES.md',
    'licenses.json'
)

$RuntimeFiles = @(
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
    'ggml-cpu-alderlake.dll',
    'LICENSE',
    'ggml-LICENSE'
)

$ExpectedFiles = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($name in $TopLevelFiles) {
    [void]$ExpectedFiles.Add($name)
}
foreach ($name in $RuntimeFiles) {
    [void]$ExpectedFiles.Add("runtimes/speech-cpp/$name")
}

$errors = [System.Collections.Generic.List[string]]::new()
$allFiles = @(Get-ChildItem -LiteralPath $StageDir -Recurse -File -Force)
$relativeFiles = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($file in $allFiles) {
    $relative = [IO.Path]::GetRelativePath($StageDir, $file.FullName).Replace('\', '/')
    [void]$relativeFiles.Add($relative)
    if (-not $ExpectedFiles.Contains($relative)) {
        $errors.Add("unexpected file in stage directory: $relative")
    }
}
foreach ($expected in $ExpectedFiles) {
    if (-not $relativeFiles.Contains($expected)) {
        $errors.Add("missing required staged file: $expected")
    }
}

if ($errors.Count -gt 0) {
    foreach ($failure in $errors) {
        [Console]::Error.WriteLine("leak-gate: FAIL $failure")
    }
    exit 1
}

$gitleaks = Get-Command 'gitleaks.exe' -ErrorAction SilentlyContinue
if (-not $gitleaks) { $gitleaks = Get-Command 'gitleaks' -ErrorAction SilentlyContinue }
if (-not $gitleaks) {
    throw 'gitleaks was not found on PATH.'
}
$gitleaksOutput = & $gitleaks.Source 'dir' '--no-banner' '--redact' '--exit-code' '1' $StageDir 2>&1
$gitleaksCode = $LASTEXITCODE
if ($gitleaksCode -ne 0) {
    $errors.Add("gitleaks reported potential secrets (exit $gitleaksCode): $($gitleaksOutput | Out-String)")
}

$BinaryLeakPatterns = @(
    @{ Label = 'CodeView PDB signature'; Needle = 'RSDS' },
    @{ Label = 'PDB reference'; Needle = '.pdb' },
    @{ Label = 'local user path'; Needle = 'C:\Users\'; Utf16 = $true },
    @{ Label = 'development tree path'; Needle = 'V:\dev\'; Utf16 = $true },
    @{ Label = 'worktree path'; Needle = 't3\worktrees'; Utf16 = $true },
    @{ Label = 'GitHub Actions workspace path'; Needle = 'D:\a\' }
)

$peFiles = @($allFiles | Where-Object { $_.Extension -ieq '.exe' } | Sort-Object FullName)
foreach ($file in $peFiles) {
    $relative = [IO.Path]::GetRelativePath($StageDir, $file.FullName).Replace('\', '/')
    $bytes = [IO.File]::ReadAllBytes($file.FullName)
    $text = [Text.Encoding]::Latin1.GetString($bytes)
    foreach ($pattern in $BinaryLeakPatterns) {
        if ($text.IndexOf($pattern.Needle, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
            $errors.Add("${relative}: contains $($pattern.Label) ($($pattern.Needle))")
            continue
        }
        if ($pattern.Utf16) {
            $wideNeedle = [Text.Encoding]::Latin1.GetString([Text.Encoding]::Unicode.GetBytes($pattern.Needle))
            if ($text.IndexOf($wideNeedle, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
                $errors.Add("${relative}: contains UTF-16LE $($pattern.Label) ($($pattern.Needle))")
            }
        }
    }
}

if ($errors.Count -gt 0) {
    foreach ($failure in $errors) {
        [Console]::Error.WriteLine("leak-gate: FAIL $failure")
    }
    exit 1
}

Write-Host ("leak-gate: OK ({0} files match allowlist, gitleaks clean, {1} executables free of debug and path leaks)" -f $relativeFiles.Count, $peFiles.Count)
