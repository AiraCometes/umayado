#Requires -Version 7
<#
.SYNOPSIS
Builds the deterministic 3-layer attribution bundle for Umayado.

Runs cargo-about against both Cargo workspaces (the root workspace and the
excluded umayado-gui workspace), merges and deduplicates the shipped crates,
adds the rune THIRD_PARTY_NOTICES.md files, the bundled speech.cpp/ggml MIT
texts, and the known model license texts, then writes THIRD_PARTY_LICENSES.md
and licenses.json into the output folder.
#>
[CmdletBinding()]
param(
    [string]$Repo = '',
    [string]$Out = '',
    [string]$Target = 'x86_64-pc-windows-msvc'
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$OutputEncoding = [Text.UTF8Encoding]::new($false)

if (-not $Repo) { $Repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path }
$Repo = (Resolve-Path -LiteralPath $Repo).Path
if (-not $Out) { $Out = Join-Path $Repo 'target/licenses' }
New-Item -ItemType Directory -Force -Path $Out | Out-Null

function Write-Utf8([string]$Path, [string]$Text) {
    $normalized = $Text -replace "`r`n?", "`n"
    if (-not $normalized.EndsWith("`n")) { $normalized += "`n" }
    [IO.File]::WriteAllText($Path, $normalized, [Text.UTF8Encoding]::new($false))
}

function Read-Normalized([string]$Path) {
    $text = Get-Content -Raw -Encoding UTF8 -LiteralPath $Path
    if ($null -eq $text) { return '' }
    return ($text -replace "`r`n?", "`n").Trim()
}

function Get-Sha256([string]$Text) {
    $bytes = [Text.Encoding]::UTF8.GetBytes($Text)
    return [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
}

function Invoke-Checked([string]$Cwd, [string]$Exe, [string[]]$Arguments) {
    Push-Location $Cwd
    try {
        $output = & $Exe @Arguments 2>&1
        $code = $LASTEXITCODE
        if ($code -ne 0) {
            throw "$Exe $($Arguments -join ' ') failed ($code):`n$($output | Out-String)"
        }
        return ($output | Out-String)
    } finally {
        Pop-Location
    }
}

function Get-SourceLabel([string]$Source) {
    if ([string]::IsNullOrEmpty($Source)) { return 'umayado' }
    if ($Source.StartsWith('git+')) {
        $trimmed = $Source.Substring(4)
        $hash = $trimmed.IndexOf('#')
        if ($hash -ge 0) { $trimmed = $trimmed.Substring(0, $hash) }
        return "git:$trimmed"
    }
    if ($Source.StartsWith('registry+')) { return 'crates.io' }
    return $Source
}

function Find-NoticeFile([string]$ManifestPath) {
    $dir = Split-Path -Parent $ManifestPath
    for ($i = 0; $i -lt 6 -and $dir; $i++) {
        $candidate = Join-Path $dir 'THIRD_PARTY_NOTICES.md'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
        $parent = Split-Path -Parent $dir
        if ($parent -eq $dir) { break }
        $dir = $parent
    }
    return $null
}

function Find-LicenseFile([string]$ManifestPath) {
    $dir = Split-Path -Parent $ManifestPath
    $local = @(Get-ChildItem -LiteralPath $dir -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^(?i)license(?:[-_]mit)?(?:\.(?:md|txt))?$' } |
        Sort-Object Name)
    if ($local.Count -gt 0) { return $local[0].FullName }
    for ($i = 0; $i -lt 6 -and $dir; $i++) {
        foreach ($name in @('LICENSE', 'LICENSE.md', 'LICENSE.txt')) {
            $candidate = Join-Path $dir $name
            if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
        }
        $parent = Split-Path -Parent $dir
        if ($parent -eq $dir) { break }
        $dir = $parent
    }
    return $null
}

function Sort-Ordinal([string[]]$Items) {
    $list = [System.Collections.Generic.List[string]]::new()
    foreach ($item in $Items) { [void]$list.Add($item) }
    $list.Sort([StringComparer]::Ordinal)
    return $list.ToArray()
}

$toolchainFile = Join-Path $Repo 'rust-toolchain.toml'
if (Test-Path -LiteralPath $toolchainFile) {
    $toolchainText = Get-Content -Raw -Encoding UTF8 -LiteralPath $toolchainFile
    $match = [regex]::Match($toolchainText, 'channel\s*=\s*"([^"]+)"')
    if ($match.Success) { $env:RUSTUP_TOOLCHAIN = $match.Groups[1].Value }
}

if (-not (Get-Command cargo-about -ErrorAction SilentlyContinue) -and
    -not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo and cargo-about are required (run through `mise run licenses`)'
}

$temp = Join-Path ([IO.Path]::GetTempPath()) ("umayado-licenses-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $temp | Out-Null
try {
    $aboutConfig = Join-Path $Repo 'about.toml'
    $rootJson = Join-Path $temp 'root.json'
    $guiJson = Join-Path $temp 'gui.json'
    $common = @('about', 'generate', '--format', 'json', '--config', $aboutConfig,
        '--locked', '--offline', '--target', $Target)
    $null = Invoke-Checked $Repo 'cargo' ($common + @(
            '--manifest-path', (Join-Path $Repo 'Cargo.toml'),
            '--output-file', $rootJson))
    $null = Invoke-Checked (Join-Path $Repo 'crates/umayado-gui') 'cargo' ($common + @(
            '--manifest-path', (Join-Path $Repo 'crates/umayado-gui/Cargo.toml'),
            '--output-file', $guiJson))

    $docs = @(
        (Get-Content -Raw -Encoding UTF8 -LiteralPath $rootJson | ConvertFrom-Json -AsHashtable),
        (Get-Content -Raw -Encoding UTF8 -LiteralPath $guiJson | ConvertFrom-Json -AsHashtable)
    )

    $crateMap = @{}
    $licenseEntries = @{}
    $manifestPaths = @{}
    foreach ($doc in $docs) {
        foreach ($crate in $doc['crates']) {
            $pkg = $crate['package']
            $name = [string]$pkg['name']
            $version = [string]$pkg['version']
            $key = "$name|$version"
            $manifestPaths[$name] = [string]$pkg['manifest_path']
            if (-not $crateMap.ContainsKey($key)) {
                $crateMap[$key] = @{
                    name     = $name
                    version  = $version
                    source   = (Get-SourceLabel ([string]$pkg['source']))
                    is_path  = [string]::IsNullOrEmpty([string]$pkg['source'])
                    declared = [string]$crate['license']
                    resolved = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
                }
            }
        }
    }
    foreach ($doc in $docs) {
        foreach ($license in $doc['licenses']) {
            $id = [string]$license['id']
            $name = [string]$license['name']
            $text = ([string]$license['text']) -replace "`r`n?", "`n"
            $text = $text.Trim()
            if (-not $id -or -not $text) { continue }
            if ($text.Contains('<copyright holders>')) {
                foreach ($used in $license['used_by']) {
                    $pkg = $used['crate']
                    $crateName = [string]$pkg['name']
                    $crateVersion = [string]$pkg['version']
                    $manifest = $manifestPaths[$crateName]
                    if (-not $manifest) {
                        throw "no manifest path for placeholder license crate $crateName $crateVersion"
                    }
                    $licenseFile = Find-LicenseFile $manifest
                    if (-not $licenseFile) {
                        throw "no license file for placeholder license crate $crateName $crateVersion"
                    }
                    $candidate = Read-Normalized $licenseFile
                    if (-not $candidate -or $candidate.Contains('<copyright holders>')) {
                        throw "unusable license file $licenseFile for $crateName $crateVersion"
                    }
                    $candidateHash = Get-Sha256 $candidate
                    $candidateKey = "$id|$candidateHash"
                    if (-not $licenseEntries.ContainsKey($candidateKey)) {
                        $licenseEntries[$candidateKey] = @{
                            id      = $id
                            name    = $name
                            text    = $candidate
                            hash    = $candidateHash
                            origins = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
                        }
                    }
                    $candidateEntry = $licenseEntries[$candidateKey]
                    $crateKey = "$crateName|$crateVersion"
                    [void]$candidateEntry['origins'].Add("$crateName $crateVersion")
                    if ($crateMap.ContainsKey($crateKey)) {
                        [void]$crateMap[$crateKey]['resolved'].Add($id)
                    }
                }
                continue
            }
            $hash = Get-Sha256 $text
            $textKey = "$id|$hash"
            if (-not $licenseEntries.ContainsKey($textKey)) {
                $licenseEntries[$textKey] = @{
                    id      = $id
                    name    = $name
                    text    = $text
                    hash    = $hash
                    origins = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
                }
            }
            $entry = $licenseEntries[$textKey]
            foreach ($used in $license['used_by']) {
                $pkg = $used['crate']
                $crateName = [string]$pkg['name']
                $crateVersion = [string]$pkg['version']
                $crateKey = "$crateName|$crateVersion"
                $origin = "$crateName $crateVersion"
                [void]$entry['origins'].Add($origin)
                if ($crateMap.ContainsKey($crateKey)) {
                    [void]$crateMap[$crateKey]['resolved'].Add($id)
                }
            }
        }
    }

    $crateList = @($crateMap.Values | Sort-Object -Property @{ Expression = { $_.name } }, @{ Expression = { $_.version } })
    foreach ($crate in $crateList) {
        if ($crate['resolved'].Count -eq 0) {
            $fallback = $crate['declared']
            if ($fallback -match '^[A-Za-z0-9.+-]+$') {
                [void]$crate['resolved'].Add($fallback)
            } else {
                throw "no resolved license for crate $($crate['name']) $($crate['version'])"
            }
        }
    }

    $runeManifest = $manifestPaths['rune']
    $a11yManifest = $manifestPaths['rune-a11y']
    if (-not $runeManifest -or -not $a11yManifest) {
        throw 'rune and rune-a11y must be in the gui workspace metadata'
    }
    $notices = @()
    foreach ($spec in @(
            @{ title = 'rune'; source = 'https://github.com/anomalyco/rune'; file = 'THIRD_PARTY_NOTICES.md'; manifest = $runeManifest },
            @{ title = 'rune-a11y'; source = 'https://github.com/anomalyco/rune'; file = 'crates/rune-a11y/THIRD_PARTY_NOTICES.md'; manifest = $a11yManifest }
        )) {
        $noticePath = Find-NoticeFile $spec.manifest
        if (-not $noticePath) { throw "missing THIRD_PARTY_NOTICES.md for $($spec.title)" }
        $noticeText = Read-Normalized $noticePath
        if (-not $noticeText) { throw "empty THIRD_PARTY_NOTICES.md for $($spec.title)" }
        $notices += [ordered]@{
            title  = $spec.title
            source = $spec.source
            file   = $spec.file
            hash   = (Get-Sha256 $noticeText)
            text   = $noticeText
        }
    }

    $speechText = Read-Normalized (Join-Path $Repo 'licenses/speech-cpp/LICENSE')
    $ggmlText = Read-Normalized (Join-Path $Repo 'licenses/speech-cpp/ggml-LICENSE')
    $speechCpp = @(
        [ordered]@{
            name     = 'speech.cpp'
            version  = '0.20.3'
            pin      = 'tag v0.20.3 = commit 5397d2bc8bd61063ac279468cf1a88ce381746e6'
            source   = 'https://github.com/nyosegawa/speech.cpp'
            license  = 'MIT'
            hash     = (Get-Sha256 $speechText)
            text     = $speechText
        },
        [ordered]@{
            name     = 'ggml (nyosegawa fork, branch speech.cpp)'
            version  = 'submodule 2e0321200c448d94b3528ff69e432125967a8430'
            pin      = 'submodule commit 2e0321200c448d94b3528ff69e432125967a8430'
            source   = 'https://github.com/nyosegawa/ggml'
            license  = 'MIT'
            hash     = (Get-Sha256 $ggmlText)
            text     = $ggmlText
        }
    )

    $modelLicenses = @()
    foreach ($id in @('Apache-2.0', 'MIT', 'CC-BY-4.0', 'OpenMDW-1.1')) {
        $text = Read-Normalized (Join-Path $Repo "licenses/models/$id.txt")
        if (-not $text) { throw "missing model license text: licenses/models/$id.txt" }
        $modelLicenses += [ordered]@{
            license = $id
            hash    = (Get-Sha256 $text)
            text    = $text
        }
    }

    $sortedLicenseTexts = @()
    $ids = @($licenseEntries.Values | ForEach-Object { $_.id } | Sort-Object -Unique)
    foreach ($id in $ids) {
        $variants = @($licenseEntries.Values | Where-Object { $_.id -eq $id } | Sort-Object -Property @{ Expression = { $_.hash } })
        $variantsOut = @()
        foreach ($variant in $variants) {
            $variantsOut += [ordered]@{
                hash    = $variant['hash']
                text    = $variant['text']
                used_by = @(Sort-Ordinal @($variant['origins']))
            }
        }
        $sortedLicenseTexts += [ordered]@{
            id    = $id
            name  = $variants[0].name
            texts = $variantsOut
        }
    }

    $cratesOut = @()
    foreach ($crate in $crateList) {
        $cratesOut += [ordered]@{
            name               = $crate['name']
            version            = $crate['version']
            source             = $crate['source']
            license_expression = $crate['declared']
            resolved_licenses  = @(Sort-Ordinal @($crate['resolved']))
            is_path            = [bool]$crate['is_path']
        }
    }

    $umayadoText = Read-Normalized (Join-Path $Repo 'LICENSE')
    $bundle = [ordered]@{
        schema               = 1
        target               = $Target
        umayado              = [ordered]@{
            name    = 'umayado'
            version = '0.1.0'
            license = 'MIT'
            hash    = (Get-Sha256 $umayadoText)
            text    = $umayadoText
        }
        shipped_crate_count  = $cratesOut.Count
        crates               = $cratesOut
        license_texts        = $sortedLicenseTexts
        notices              = $notices
        speech_cpp           = $speechCpp
        model_license_texts  = $modelLicenses
    }
    $json = $bundle | ConvertTo-Json -Depth 16
    Write-Utf8 (Join-Path $Out 'licenses.json') $json

    $md = [System.Collections.Generic.List[string]]::new()
    $md.Add('# Third-Party License Attribution Bundle')
    $md.Add('')
    $md.Add('Generated deterministically from pinned Cargo metadata, cargo-about, speech.cpp v0.20.3 sources, and known model license texts.')
    $md.Add('')
    $md.Add('## 1. umayado project license')
    $md.Add('')
    $md.Add('```text')
    $md.Add($umayadoText)
    $md.Add('```')
    $md.Add('')
    $md.Add('## 2. Rust workspaces (root workspace + umayado-gui workspace)')
    $md.Add('')
    $md.Add("Shipped packages for ``$Target`` (normal + build dependencies, dev dependencies excluded): $($cratesOut.Count) unique crates.")
    $md.Add('')
    $md.Add('| Crate | Version | Source | Declared license | Included license(s) |')
    $md.Add('|---|---|---|---|---|')
    foreach ($crate in $cratesOut) {
        $sourceLabel = if ($crate['is_path']) { 'umayado (path)' } else { $crate['source'] }
        if ($sourceLabel.Length -gt 55) { $sourceLabel = $sourceLabel.Substring(0, 52) + '...' }
        $resolved = $crate['resolved_licenses'] -join ', '
        $md.Add("| $($crate['name']) | $($crate['version']) | $sourceLabel | $($crate['license_expression']) | $resolved |")
    }
    $md.Add('')
    $md.Add('### License texts used by Rust crates')
    foreach ($group in $sortedLicenseTexts) {
        $md.Add('')
        $md.Add("#### $($group['id'])")
        foreach ($variant in $group['texts']) {
            $origins = @($variant['used_by'])
            $shown = $origins | Select-Object -First 8
            $applies = $shown -join ', '
            if ($origins.Count -gt 8) { $applies += " and $($origins.Count - 8) more" }
            $md.Add('')
            $md.Add("Applies to: $applies")
            $md.Add('')
            $md.Add('```text')
            $md.Add($variant['text'])
            $md.Add('```')
        }
    }
    $md.Add('')
    $md.Add('### Third-party notices from dependencies')
    foreach ($notice in $notices) {
        $md.Add('')
        $md.Add("Source: $($notice['title']) ($($notice['file']))")
        $md.Add('')
        $md.Add('```text')
        $md.Add($notice['text'])
        $md.Add('```')
    }
    $md.Add('')
    $md.Add('## 3. speech.cpp 0.20.3 and ggml')
    $md.Add('')
    $md.Add('| Component | Pin | License | Source |')
    $md.Add('|---|---|---|---|')
    foreach ($component in $speechCpp) {
        $md.Add("| $($component['name']) | $($component['pin']) | $($component['license']) | $($component['source']) |")
    }
    foreach ($component in $speechCpp) {
        $md.Add('')
        $md.Add("### $($component['name']) ($($component['license']))")
        $md.Add('')
        $md.Add('```text')
        $md.Add($component['text'])
        $md.Add('```')
    }
    $md.Add('')
    $md.Add('## 4. Model license texts')
    $md.Add('')
    $md.Add('These texts cover the licenses declared by the models Umayado can use. The model files themselves are listed inside the app under 出典とライセンス.')
    foreach ($model in $modelLicenses) {
        $md.Add('')
        $md.Add("### $($model['license'])")
        $md.Add('')
        $md.Add('```text')
        $md.Add($model['text'])
        $md.Add('```')
    }
    Write-Utf8 (Join-Path $Out 'THIRD_PARTY_LICENSES.md') ($md -join "`n")

    "shipped_unique_crates: $($cratesOut.Count)"
    "license_text_groups: $($sortedLicenseTexts.Count)"
    "license_text_variants: $($licenseEntries.Count)"
    "notices: $($notices.Count)"
    "speech_cpp_components: $($speechCpp.Count)"
    "model_license_texts: $($modelLicenses.Count)"
    "output: $Out"
} finally {
    Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
}
