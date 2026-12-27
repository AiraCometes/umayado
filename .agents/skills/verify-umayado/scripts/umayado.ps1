#Requires -Version 7
<#
Drives the real umayado GUI and CLI for verification. See ../SKILL.md.

  umayado.ps1 prepare                              build, stage, seed; prints the run id
  umayado.ps1 launch  -Run <id>                    start the GUI and wait until it is usable
  umayado.ps1 doctor  -Run <id>                    read-only: is this instance worth driving?
  umayado.ps1 tree    -Run <id> [-Id <key>] [-Label <name>]    print the UI tree under -Id; -Label also saves it
  umayado.ps1 shot    -Run <id> -Label <name>      save a PNG of the window
  umayado.ps1 click   -Run <id> -Id <key> | -Name <text>
  umayado.ps1 rightclick -Run <id> -Id <key>     right-click from the element's centre
  umayado.ps1 focus   -Run <id> -Id <key>          give keyboard focus to the element
  umayado.ps1 set     -Run <id> -Id <key> -Text <text>
  umayado.ps1 key     -Run <id> -Text <keys>       e.g. j, k, p, 1, 2, 3, [, ], ctrl+k, shift+{F10}, {DELETE}, {SPACE}, {ENTER}, {ESC}, {UP}, {DOWN}
  umayado.ps1 drag    -Run <id> -Id <key> -Dx <px> -Dy <px>   drag from the element's centre
  umayado.ps1 open    -Run <id> -Path <file> [-Id workbench-open]
  umayado.ps1 wait    -Run <id> -Id <key> | -Text <substring> [-Gone] [-Enabled] [-Timeout 60]
  umayado.ps1 cli     -Run <id> -Label <name> -CliArgs "<arg>,<arg>,..."   (no commas inside an argument)
  umayado.ps1 quit    -Run <id>                    close the window the way a user does
  umayado.ps1 cleanup -Run <id>                    stop what this run started, delete work/, keep evidence/
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)]
    [ValidateSet('prepare', 'launch', 'doctor', 'tree', 'shot', 'click', 'rightclick', 'set', 'key', 'focus', 'drag', 'open', 'wait', 'cli', 'quit', 'cleanup')]
    [string]$Command,
    [string]$Run,
    [string]$Id,
    [string]$Name,
    [string]$Text,
    [string]$Path,
    [string]$Label,
    [string[]]$CliArgs = @(),
    [int]$Timeout = 60,
    [int]$Dx = 0,
    [int]$Dy = 0,
    [switch]$Gone,
    [switch]$Enabled
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$OutputEncoding = [Text.UTF8Encoding]::new($false)

$Repo = (Resolve-Path "$PSScriptRoot/../../../..").Path
$Root = if ($env:UMAYADO_VERIFY_ROOT) { $env:UMAYADO_VERIFY_ROOT } else { 'V:\tmp\umayado-verify' }
$ModelsDir = if ($env:UMAYADO_MODELS) { $env:UMAYADO_MODELS } else { 'V:\cache\umayado-models' }

function Stop-Verify([string]$Message) {
    if ($script:Evidence -and (Test-Path $script:Evidence)) { Write-ActionLog "FAIL $Message" }
    [Console]::Error.WriteLine("FAIL: $Message")
    exit 1
}

function Write-ActionLog([string]$Line) {
    Add-Content -LiteralPath "$script:Evidence\actions.log" -Value "$([datetime]::Now.ToString('HH:mm:ss.fff')) $Line"
}

function Get-SourceState {
    $head = git -C $Repo rev-parse HEAD
    $diff = (git -C $Repo diff HEAD -- crates Cargo.toml Cargo.lock) -join "`n"
    $new = (git -C $Repo ls-files --others --exclude-standard -- crates) -join "`n"
    $bytes = [Text.Encoding]::UTF8.GetBytes("$diff`n$new")
    $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).Substring(0, 12)
    if ($diff -or $new) { "$head+dirty-$hash" } else { $head }
}

# ---- the run ----------------------------------------------------------------

if ($Command -ne 'prepare') {
    if (-not $Run) { Stop-Verify '-Run is required; "prepare" prints it' }
    if ($Run -notmatch '^[A-Za-z0-9-]+$') { Stop-Verify "not a run id: $Run" }
    $RunDir = Join-Path $Root $Run
    $Work = "$RunDir\work"
    $script:Evidence = "$RunDir\evidence"
    if (-not (Test-Path "$RunDir\run.json")) { Stop-Verify "no such run: $RunDir" }
    $State = Get-Content -Raw "$RunDir\run.json" | ConvertFrom-Json -AsHashtable
}

function Save-State { $State | ConvertTo-Json | Set-Content -LiteralPath "$RunDir\run.json" }

# Only ever our own process: same PID, same start time, same staged path.
function Get-Gui {
    if (-not $State.pid) { return $null }
    $p = Get-Process -Id $State.pid -ErrorAction SilentlyContinue
    if ($p -and $p.Path -eq "$Work\bin\umayado-gui.exe" -and $p.StartTime.ToFileTimeUtc() -eq $State.started) { $p }
}

function Get-RunProcesses {
    Get-Process umayado, umayado-gui -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$Work\bin\*" }
}

# ---- UI Automation ----------------------------------------------------------

function Initialize-Ui {
    Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing.Common
    Add-Type -Namespace Verify -Name Win32 -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr SendMessageW(IntPtr h, uint m, IntPtr w, string l);
[DllImport("user32.dll")] public static extern uint MapVirtualKeyW(uint c, uint t);
[DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
[DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
[DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool attach);
[DllImport("user32.dll", SetLastError = true)] public static extern bool GetKeyboardState([Out] byte[] state);
[DllImport("user32.dll", SetLastError = true)] public static extern bool SetKeyboardState([In] byte[] state);
[StructLayout(LayoutKind.Sequential)] public struct Point { public int X; public int Y; }
[DllImport("user32.dll")] public static extern bool ScreenToClient(IntPtr h, ref Point p);
[DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
[DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
[DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c);
[StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
'@
    [void][Verify.Win32]::SetProcessDpiAwarenessContext([IntPtr]::new(-4))
}

function Get-Window {
    $p = Get-Gui
    if (-not $p) { Stop-Verify 'the GUI of this run is not running' }
    $p.Refresh()
    if ($p.MainWindowHandle -eq 0) { return $null }
    # A minimized window draws nothing, so its UI tree goes empty and clicks wait unseen.
    if ([Verify.Win32]::IsIconic($p.MainWindowHandle)) {
        [void][Verify.Win32]::ShowWindow($p.MainWindowHandle, 4) # SW_SHOWNOACTIVATE: takes no focus
        Write-ActionLog 'window was minimized; restored it'
        Start-Sleep -Milliseconds 800
    }
    [Windows.Automation.AutomationElement]::FromHandle($p.MainWindowHandle)
}

function Find-Element([string]$ById, [string]$ByName, [switch]$Pressable) {
    $ae = [Windows.Automation.AutomationElement]
    $window = Get-Window
    if (-not $window) { return $null }
    if ($ById) {
        return $window.FindFirst('Descendants', [Windows.Automation.PropertyCondition]::new($ae::AutomationIdProperty, $ById))
    }
    $hits = @($window.FindAll('Descendants', [Windows.Automation.Condition]::TrueCondition) |
            Where-Object {
                # Rows come and go while a job runs; one that vanished between the two calls is no match.
                try { $c = $_.Current; $n = $c.Name } catch [Windows.Automation.ElementNotAvailableException] { $n = $null }
                $n -and $n.Contains($ByName) -and (-not $Pressable -or $c.IsKeyboardFocusable)
            })
    if ($hits.Count) { $hits[0] }
}

# The tree is briefly empty while a frame is replaced, so one miss proves nothing.
function Find-Soon([string]$ById, [string]$ByName, [switch]$Pressable) {
    $script:hit = $null
    [void](Wait-Until { $script:hit = Find-Element $ById $ByName -Pressable:$Pressable; [bool]$script:hit } 3)
    $script:hit
}

function Get-TreeLines([string]$From) {
    # From the app's own root, so an open file dialog does not list the user's folders in the evidence.
    $window = Find-Soon $From
    if (-not $window) { Stop-Verify "no element #$From" }
    foreach ($e in $window.FindAll('Descendants', [Windows.Automation.Condition]::TrueCondition)) {
        try { $c = $e.Current } catch [Windows.Automation.ElementNotAvailableException] { continue }
        $flags = ''
        if (-not $c.IsEnabled) { $flags += ' disabled' }
        $p = $null
        if ($e.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$p) -and $p.Current.IsSelected) { $flags += ' selected' }
        if ($e.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref]$p)) { $flags += " value='$($p.Current.Value)'" }
        if ($c.HasKeyboardFocus) { $flags += ' focused' }
        if ($c.Name -in '○', '●' -or -not ($c.Name -or $c.AutomationId)) { continue } # radio marks say no more than 'selected'
        "{0,-12} #{1} '{2}'{3}" -f $c.ControlType.ProgrammaticName.Replace('ControlType.', ''), $c.AutomationId, $c.Name, $flags
    }
}

function Wait-Until([scriptblock]$Test, [int]$Seconds) {
    $end = [datetime]::Now.AddSeconds($Seconds)
    do {
        try { if (& $Test) { return $true } } catch [Windows.Automation.ElementNotAvailableException] { }
        Start-Sleep -Milliseconds 150
    } while ([datetime]::Now -lt $end)
    $false
}

function Invoke-Element($Element, [string]$What) {
    if (-not $Element) { Stop-Verify "no element $What" }
    if (-not $Element.Current.IsEnabled) { Stop-Verify "element $What is disabled" }
    $p = $null
    if ($Element.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$p)) { $p.Invoke(); return }
    if ($Element.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$p)) { $p.Select(); return }
    if ($Element.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$p)) {
        if ($p.Current.ExpandCollapseState -eq 'Expanded') { $p.Collapse() } else { $p.Expand() }
        return
    }
    if ($Element.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$p)) { $p.Toggle(); return }
    Stop-Verify "element $What cannot be pressed"
}

# ---- commands ---------------------------------------------------------------

function New-Recording([string]$File, [int]$Repeat) {
    # Two installed Japanese voices, so speaker separation has two people to find.
    Add-Type -AssemblyName System.Speech
    $format = [System.Speech.AudioFormat.SpeechAudioFormatInfo]::new(16000, 'Sixteen', 'Mono')
    $speech = [System.Speech.Synthesis.SpeechSynthesizer]::new()
    $voices = @($speech.GetInstalledVoices() | Where-Object { $_.VoiceInfo.Culture.Name -eq 'ja-JP' } | ForEach-Object { $_.VoiceInfo })
    $woman = $voices | Where-Object Gender -EQ 'Female' | Select-Object -First 1
    $man = $voices | Where-Object Gender -EQ 'Male' | Select-Object -First 1
    if (-not ($woman -and $man)) { Stop-Verify 'needs one female and one male ja-JP speech voice (Windows Settings > Time & language > Speech)' }
    $lines = @(
        @($woman, 'おはようございます。今日の会議を始めます。'),
        @($man, 'よろしくお願いします。まず予算の話をしましょう。'),
        @($woman, '来月の予算は、三百万円を予定しています。'),
        @($man, 'わかりました。資料は金曜日までに送ります。'),
        @($woman, 'ありがとうございます。それでは終わります。')
    )
    $speech.SetOutputToWaveFile($File, $format)
    for ($i = 0; $i -lt $Repeat; $i++) {
        foreach ($line in $lines) {
            $prompt = [System.Speech.Synthesis.PromptBuilder]::new([cultureinfo]'ja-JP')
            $prompt.StartVoice($line[0].Name)
            $prompt.AppendText($line[1])
            $prompt.EndVoice()
            $prompt.AppendBreak([timespan]::FromSeconds(1.2))
            $speech.Speak($prompt)
        }
    }
    $speech.Dispose()
}

switch ($Command) {
    'prepare' {
        $dll = $env:UMAYADO_DLL
        if (-not $dll -and (Get-Command mise -ErrorAction SilentlyContinue)) {
            $speechDir = (mise -C $Repo where github:nyosegawa/speech.cpp 2>$null | Out-String).Trim()
            if ($LASTEXITCODE -eq 0 -and $speechDir) {
                $candidate = Join-Path $speechDir 'speech.dll'
                if (Test-Path -LiteralPath $candidate) { $dll = $candidate }
            }
        }
        if (-not $dll) {
            $fallback = "$Repo\target\release\speech.dll"
            if (Test-Path -LiteralPath $fallback) { $dll = $fallback }
        }
        if (-not $dll -or -not (Test-Path -LiteralPath $dll)) {
            Stop-Verify "speech.dll not found; run 'mise install github:nyosegawa/speech.cpp' or set UMAYADO_DLL"
        }
        $dll = (Resolve-Path -LiteralPath $dll).Path
        if (-not (Get-ChildItem $ModelsDir -Filter *.gguf -ErrorAction SilentlyContinue)) { Stop-Verify "no .gguf models in $ModelsDir; set UMAYADO_MODELS" }
        $source = Get-SourceState
        foreach ($crate in @($Repo, "$Repo\crates\umayado-gui")) {
            Push-Location $crate # rust-toolchain.toml is picked up from the current folder
            $built = if ($crate -eq $Repo) { cargo build --release -p umayado 2>&1 } else { cargo build --release 2>&1 }
            $code = $LASTEXITCODE
            Pop-Location
            if ($code -ne 0) { $built | Select-Object -Last 40 | Out-Host; Stop-Verify "cargo build failed in $crate" }
        }
        $Run = '{0}-{1}' -f [datetime]::Now.ToString('yyyyMMdd-HHmmss'), $PID
        $RunDir = Join-Path $Root $Run
        $Work = "$RunDir\work"
        $script:Evidence = "$RunDir\evidence"
        New-Item -ItemType Directory -Force "$Work\bin", "$Work\media", "$Work\out", $script:Evidence | Out-Null
        Copy-Item "$Repo\target\release\umayado.exe", $dll, "$Repo\crates\umayado-gui\target\release\umayado-gui.exe" "$Work\bin"
        Get-ChildItem -LiteralPath (Split-Path -Parent $dll) -Filter 'ggml*.dll' -File | Copy-Item -Destination "$Work\bin"
        New-Recording "$Work\media\kaigi.wav" 1
        New-Recording "$Work\media\kaigi-long.wav" 12
        Set-Content -LiteralPath "$Work\media\not-audio.wav" -Value 'this is not audio'
        $State = @{ source = $source; models = $ModelsDir; pid = 0; started = 0 }
        Save-State
        Write-ActionLog "prepare source=$source"
        "run:      $Run"
        "media:    $Work\media (kaigi.wav, kaigi-long.wav, not-audio.wav)"
        "evidence: $script:Evidence"
    }
    'launch' {
        if (Get-Gui) { Stop-Verify 'this run already has a GUI; quit it first' }
        Initialize-Ui
        $env:UMAYADO_SETTINGS = "$Work\settings.txt"
        $env:UMAYADO_MODELS = $State.models
        $env:UMAYADO_RECORDS = "$Work\library"
        Remove-Item Env:UMAYADO_WORKER_EXE -ErrorAction SilentlyContinue
        # Through WMI, because an agent's shell may kill its own children when the command returns.
        $startup = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{
            EnvironmentVariables = [string[]](Get-ChildItem Env: | ForEach-Object { "$($_.Name)=$($_.Value)" })
        }
        $made = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
            CommandLine = "`"$Work\bin\umayado-gui.exe`""; CurrentDirectory = $Work; ProcessStartupInformation = $startup
        }
        if ($made.ReturnValue -ne 0) { Stop-Verify "Win32_Process.Create returned $($made.ReturnValue)" }
        $p = Get-Process -Id $made.ProcessId
        $State.pid = $p.Id
        $State.started = $p.StartTime.ToFileTimeUtc()
        Save-State
        if (-not (Wait-Until { (Find-Element 'workbench-open') -or (Find-Element 'sidebar') } $Timeout)) { Stop-Verify 'the start screen did not appear' }
        Write-ActionLog "launch pid=$($p.Id)"
        "ready pid=$($p.Id)"
    }
    'doctor' {
        $bad = 0
        $check = {
            param($Ok, $What)
            if (-not $Ok) { $script:bad++ }
            "{0} {1}" -f ($Ok ? 'ok  ' : 'BAD '), $What
        }
        $script:bad = 0
        & $check ($State.source -eq (Get-SourceState)) "staged build matches the checkout ($($State.source))"
        foreach ($f in 'umayado.exe', 'umayado-gui.exe', 'speech.dll', 'ggml.dll', 'ggml-base.dll') { & $check (Test-Path "$Work\bin\$f") "staged $f" }
        & $check ([bool](Get-ChildItem $State.models -Filter *.gguf -ErrorAction SilentlyContinue)) "models in $($State.models)"
        $gui = Get-Gui
        & $check ([bool]$gui) "GUI process is ours (pid $($State.pid))"
        if ($gui) {
            Initialize-Ui
            & $check $gui.Responding 'window responds'
            & $check ([bool](Find-Element 'root')) 'UI tree is readable'
            & $check (-not [Verify.Win32]::IsIconic($gui.MainWindowHandle)) 'window is not minimized'
        }
        if ($script:bad) { [Console]::Error.WriteLine("$script:bad problem(s)"); exit 1 }
    }
    'tree' {
        Initialize-Ui
        $lines = @(Get-TreeLines ($Id ? $Id : 'root'))
        if ($Label) { $lines | Set-Content -LiteralPath "$script:Evidence\$Label.tree.txt"; Write-ActionLog "tree $Label" }
        $lines
    }
    'shot' {
        if (-not $Label) { Stop-Verify 'shot needs -Label' }
        Initialize-Ui
        [void](Get-Window)
        $h = (Get-Gui).MainWindowHandle
        $r = [Verify.Win32+RECT]::new()
        [void][Verify.Win32]::GetWindowRect($h, [ref]$r)
        $bitmap = [Drawing.Bitmap]::new($r.R - $r.L, $r.B - $r.T)
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        $dc = $graphics.GetHdc()
        $ok = [Verify.Win32]::PrintWindow($h, $dc, 2) # PW_RENDERFULLCONTENT: works while covered
        $graphics.ReleaseHdc($dc)
        $graphics.Dispose()
        if (-not $ok) { Stop-Verify 'PrintWindow failed' }
        $file = "$script:Evidence\$Label.png"
        $bitmap.Save($file)
        $bitmap.Dispose()
        Write-ActionLog "shot $Label"
        $file
    }
    'click' {
        Initialize-Ui
        $what = $Id ? "#$Id" : "'$Name'"
        if (-not ($Id -or $Name)) { Stop-Verify 'click needs -Id or -Name' }
        Invoke-Element (Find-Soon $Id $Name -Pressable) $what
        Write-ActionLog "click $what"
        "clicked $what"
    }
    'rightclick' {
        Initialize-Ui
        if (-not $Id) { Stop-Verify 'rightclick needs -Id' }
        $e = Find-Soon $Id
        if (-not $e) { Stop-Verify "no element #$Id" }
        $r = $e.Current.BoundingRectangle
        $x = [int]($r.X + $r.Width / 2)
        $y = [int]($r.Y + $r.Height / 2)
        $p = Get-Gui
        $h = $p.MainWindowHandle
        $pt = New-Object Verify.Win32+Point
        $pt.X = $x; $pt.Y = $y
        [void][Verify.Win32]::ScreenToClient($h, [ref]$pt)
        $mk = { param([int]$mx, [int]$my) [IntPtr](($my -shl 16) -bor ($mx -band 0xFFFF)) }
        [void][Verify.Win32]::PostMessageW($h, 0x0200, [IntPtr]0, (& $mk $pt.X $pt.Y))
        Start-Sleep -Milliseconds 40
        [void][Verify.Win32]::PostMessageW($h, 0x0204, [IntPtr]2, (& $mk $pt.X $pt.Y))
        Start-Sleep -Milliseconds 60
        [void][Verify.Win32]::PostMessageW($h, 0x0205, [IntPtr]0, (& $mk $pt.X $pt.Y))
        Start-Sleep -Milliseconds 120
        Write-ActionLog "rightclick #$Id at client ($($pt.X),$($pt.Y))"
        "right-clicked #$Id"
    }
    'focus' {
        Initialize-Ui
        $e = Find-Soon $Id
        if (-not $e) { Stop-Verify "no element #$Id" }
        $e.SetFocus()
        Write-ActionLog "focus #$Id"
        "focused #$Id"
    }
    'drag' {
        Initialize-Ui
        $e = Find-Soon $Id
        if (-not $e) { Stop-Verify "no element #$Id" }
        $r = $e.Current.BoundingRectangle
        $x = [int]($r.X + $r.Width / 2)
        $y = [int]($r.Y + $r.Height / 2)
        $p = Get-Gui
        $h = $p.MainWindowHandle
        $scale = [Verify.Win32]::GetDpiForWindow($h) / 96.0
        if ($scale -lt 1.0) { $scale = 1.0 }
        $pt = New-Object Verify.Win32+Point
        $pt.X = $x; $pt.Y = $y
        [void][Verify.Win32]::ScreenToClient($h, [ref]$pt)
        $cx = $pt.X
        $cy = $pt.Y
        $mk = { param([int]$mx, [int]$my) [IntPtr](($my -shl 16) -bor ($mx -band 0xFFFF)) }
        [void][Verify.Win32]::PostMessageW($h, 0x0200, [IntPtr]0, (& $mk $cx $cy))
        Start-Sleep -Milliseconds 40
        [void][Verify.Win32]::PostMessageW($h, 0x0201, [IntPtr]1, (& $mk $cx $cy))
        Start-Sleep -Milliseconds 60
        $steps = 12
        for ($i = 1; $i -le $steps; $i++) {
            $mx = $cx + [int]($Dx * $scale * $i / $steps)
            $my = $cy + [int]($Dy * $scale * $i / $steps)
            [void][Verify.Win32]::PostMessageW($h, 0x0200, [IntPtr]1, (& $mk $mx $my))
            Start-Sleep -Milliseconds 25
        }
        Start-Sleep -Milliseconds 80
        $mx = $cx + [int]($Dx * $scale)
        $my = $cy + [int]($Dy * $scale)
        [void][Verify.Win32]::PostMessageW($h, 0x0202, [IntPtr]0, (& $mk $mx $my))
        Start-Sleep -Milliseconds 120
        Write-ActionLog "drag #$Id by ($Dx,$Dy) from client ($cx,$cy)"
        "dragged #$Id by ($Dx,$Dy)"
    }
    'set' {
        Initialize-Ui
        $e = Find-Soon $Id
        if (-not $e) { Stop-Verify "no element #$Id" }
        $p = $null
        if (-not $e.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref]$p)) { Stop-Verify "#$Id takes no text" }
        $p.SetValue($Text)
        Write-ActionLog "set #$Id '$Text'"
        "set #$Id"
    }
    'key' {
        Initialize-Ui
        [void](Get-Window)
        $h = (Get-Gui).MainWindowHandle
        $named = @{ '{SPACE}' = 0x20; '{ENTER}' = 0x0D; '{ESC}' = 0x1B; '{UP}' = 0x26; '{DOWN}' = 0x28; '{LEFT}' = 0x25; '{RIGHT}' = 0x27; '{TAB}' = 0x09; '{PGUP}' = 0x21; '{PGDN}' = 0x22; '{HOME}' = 0x24; '{END}' = 0x23; '{DELETE}' = 0x2E; '{F1}' = 0x70; '{F2}' = 0x71; '{F3}' = 0x72; '{F4}' = 0x73; '{F5}' = 0x74; '{F6}' = 0x75; '{F7}' = 0x76; '{F8}' = 0x77; '{F9}' = 0x78; '{F10}' = 0x79; '{F11}' = 0x7A; '{F12}' = 0x7B; 'tab' = 0x09; '[' = 0xDB; ']' = 0xDD }
        $send = {
            param([int]$code, [long]$extra = 0)
            $scan = [Verify.Win32]::MapVirtualKeyW($code, 0)
            $down = [long](1 -bor ($scan -shl 16) -bor $extra)
            [void][Verify.Win32]::PostMessageW($h, 0x0100, [IntPtr]$code, [IntPtr]$down)
            [void][Verify.Win32]::PostMessageW($h, 0x0101, [IntPtr]$code, [IntPtr]($down -bor 0xC0000000L))
        }
        $ctrlChord = $Text -match '^ctrl\+(?:(shift)\+)?(.+)$'
        $altChord = $Text -match '^alt\+(.+)$'
        $shifted = $false
        $ctrlDown = $false
        $altDown = $false
        $keyText = $Text
        if ($ctrlChord) {
            $ctrlDown = $true
            $shifted = [bool]$Matches[1]
            $keyText = $Matches[2]
        } elseif ($altChord) {
            $altDown = $true
            $keyText = $Matches[1]
        } elseif ($Text -match '^shift\+(.+)$') {
            $shifted = $true
            $keyText = $Matches[1]
        }
        if ($ctrlChord -or $altChord -or $shifted) {
            if ($named.ContainsKey($keyText)) { $vk = $named[$keyText] }
            elseif ($keyText -match '^[a-z0-9]$') { $vk = [int][char]$keyText.ToUpperInvariant() }
            else { Stop-Verify "unknown key $Text" }
            $targetPid = [uint32]0
            $guiThread = [Verify.Win32]::GetWindowThreadProcessId($h, [ref]$targetPid)
            $me = [Verify.Win32]::GetCurrentThreadId()
            if (-not [Verify.Win32]::AttachThreadInput($me, $guiThread, $true)) {
                Stop-Verify "could not attach to the app's input queue for $Text; this script never uses global input"
            }
            try {
                $saved = New-Object byte[] 256
                [void][Verify.Win32]::GetKeyboardState($saved)
                $state = [byte[]]$saved.Clone()
                if ($ctrlDown) { $state[0x11] = 0x80; $state[0xA2] = 0x80 }
                if ($altDown) { $state[0x12] = 0x80; $state[0xA4] = 0x80 }
                if ($shifted) { $state[0x10] = 0x80; $state[0xA0] = 0x80 }
                if (-not [Verify.Win32]::SetKeyboardState($state)) { Stop-Verify "could not set keyboard state for $Text" }
                $scanCtrl = [Verify.Win32]::MapVirtualKeyW(0x11, 0)
                $scanAlt = [Verify.Win32]::MapVirtualKeyW(0x12, 0)
                $scanShift = [Verify.Win32]::MapVirtualKeyW(0x10, 0)
                $scanKey = [Verify.Win32]::MapVirtualKeyW($vk, 0)
                $extended = if ($vk -in 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2E) { 0x01000000L } else { 0L }
                $down = { param([long]$scan, [long]$extra = 0) [long](1 -bor ($scan -shl 16) -bor $extra) }
                $up = { param([long]$scan, [long]$extra = 0) [long](1 -bor ($scan -shl 16) -bor $extra -bor 0xC0000000L) }
                if ($shifted) {
                    [void][Verify.Win32]::PostMessageW($h, 0x0100, [IntPtr]0x10, [IntPtr](& $down $scanShift))
                    Start-Sleep -Milliseconds 60
                }
                if ($ctrlDown) {
                    [void][Verify.Win32]::PostMessageW($h, 0x0100, [IntPtr]0x11, [IntPtr](& $down $scanCtrl))
                    Start-Sleep -Milliseconds 80
                }
                if ($altDown) {
                    [void][Verify.Win32]::PostMessageW($h, 0x0104, [IntPtr]0x12, [IntPtr](& $down $scanAlt 0x20000000L))
                    Start-Sleep -Milliseconds 60
                }
                $state[$vk] = 0x80
                [void][Verify.Win32]::SetKeyboardState($state)
                $msgDown = if ($altDown) { 0x0104 } else { 0x0100 }
                $msgUp = if ($altDown) { 0x0105 } else { 0x0101 }
                $altBit = if ($altDown) { 0x20000000L } else { 0L }
                [void][Verify.Win32]::PostMessageW($h, $msgDown, [IntPtr]$vk, [IntPtr](& $down $scanKey ($extended -bor $altBit)))
                Start-Sleep -Milliseconds 140
                $state[$vk] = 0x00
                [void][Verify.Win32]::SetKeyboardState($state)
                [void][Verify.Win32]::PostMessageW($h, $msgUp, [IntPtr]$vk, [IntPtr](& $up $scanKey ($extended -bor $altBit)))
                Start-Sleep -Milliseconds 60
                if ($altDown) {
                    $state[0x12] = 0x00; $state[0xA4] = 0x00
                }
                if ($ctrlDown) {
                    $state[0x11] = 0x00; $state[0xA2] = 0x00
                }
                if ($shifted) {
                    $state[0x10] = 0x00; $state[0xA0] = 0x00
                }
                [void][Verify.Win32]::SetKeyboardState($state)
                if ($altDown) {
                    [void][Verify.Win32]::PostMessageW($h, 0x0101, [IntPtr]0x12, [IntPtr](& $up $scanAlt))
                }
                if ($ctrlDown) {
                    [void][Verify.Win32]::PostMessageW($h, 0x0101, [IntPtr]0x11, [IntPtr](& $up $scanCtrl))
                }
                if ($shifted) {
                    [void][Verify.Win32]::PostMessageW($h, 0x0101, [IntPtr]0x10, [IntPtr](& $up $scanShift))
                }
                Start-Sleep -Milliseconds 40
                [void][Verify.Win32]::SetKeyboardState($saved)
            } finally {
                [void][Verify.Win32]::AttachThreadInput($me, $guiThread, $false)
            }
        } else {
            if ($named.ContainsKey($keyText)) { $vk = $named[$keyText] }
            elseif ($keyText -match '^[a-z0-9]$') { $vk = [int][char]$keyText.ToUpperInvariant() }
            else { Stop-Verify "unknown key $Text" }
            $extended = $vk -in 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2E ? 0x01000000 : 0
            & $send $vk $extended
        }
        Write-ActionLog "key $Text"
        "sent $Text"
    }
    'open' {
        Initialize-Ui
        if (-not (Test-Path -LiteralPath $Path)) { Stop-Verify "no such file: $Path" }
        $full = (Resolve-Path -LiteralPath $Path).Path
        $button = $Id
        if (-not $button) {
            if (-not (Find-Element 'workbench-open') -and (Find-Element 'new-recording')) {
                Invoke-Element (Find-Soon 'new-recording') '#new-recording'
                Write-ActionLog 'click #new-recording'
            }
            [void](Wait-Until { $script:button = @('workbench-open', 'open-button') | Where-Object { Find-Element $_ } | Select-Object -First 1; [bool]$script:button } 5)
            $button = $script:button
            if (-not $button) { Stop-Verify 'no open button on this screen; leave settings first' }
        }
        Invoke-Element (Find-Soon $button) "#$button"
        $ae = [Windows.Automation.AutomationElement]
        $dialogTest = [Windows.Automation.AndCondition]::new(
            [Windows.Automation.PropertyCondition]::new($ae::ClassNameProperty, '#32770'),
            [Windows.Automation.PropertyCondition]::new($ae::ProcessIdProperty, [int]$State.pid))
        $script:dialog = $null
        $found = Wait-Until {
            $script:dialog = (Get-Window).FindFirst('Children', $dialogTest)
            if (-not $script:dialog) { $script:dialog = $ae::RootElement.FindFirst('Children', $dialogTest) }
            [bool]$script:dialog
        } 15
        if (-not $found) { Stop-Verify 'the file dialog did not open' }
        # In every Windows file dialog 1148 is the file name box and 1 the Open button. UI Automation
        # shows them only as bare panes, so they are driven with window messages.
        $button1 = $null
        $edit = $null
        $script:parts = $null
        [void](Wait-Until {
                $script:parts = @($script:dialog.FindAll('Descendants', [Windows.Automation.Condition]::TrueCondition) | Where-Object { $_.Current.NativeWindowHandle })
                [bool]($script:parts | Where-Object { $_.Current.AutomationId -eq '1148' -and $_.Current.ClassName -eq 'Edit' })
            } 10)
        $edit = $script:parts | Where-Object { $_.Current.AutomationId -eq '1148' -and $_.Current.ClassName -eq 'Edit' } | Select-Object -First 1
        $button1 = $script:parts | Where-Object { $_.Current.AutomationId -eq '1' -and $_.Current.ClassName -eq 'Button' } | Select-Object -First 1
        if (-not ($edit -and $button1)) { Stop-Verify 'the file dialog has no file name box or Open button' }
        [void][Verify.Win32]::SendMessageW([IntPtr]$edit.Current.NativeWindowHandle, 0x000C, [IntPtr]::Zero, $full) # WM_SETTEXT
        [void][Verify.Win32]::PostMessageW([IntPtr]$button1.Current.NativeWindowHandle, 0x00F5, [IntPtr]::Zero, [IntPtr]::Zero) # BM_CLICK
        if (-not (Wait-Until { -not ((Get-Window).FindFirst('Children', $dialogTest)) -and -not ($ae::RootElement.FindFirst('Children', $dialogTest)) } 15)) { Stop-Verify 'the file dialog did not close' }
        Write-ActionLog "open $full through #$button"
        "opened $full"
    }
    'wait' {
        Initialize-Ui
        if (-not ($Id -or $Text)) { Stop-Verify 'wait needs -Id or -Text' }
        $what = $Id ? "#$Id" : "'$Text'"
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $ok = Wait-Until {
            $e = Find-Element $Id $Text
            if ($Gone) { return -not $e }
            $e -and (-not $Enabled -or $e.Current.IsEnabled)
        } $Timeout
        $goal = ($Gone ? 'gone ' : '') + ($Enabled ? 'enabled ' : '') + $what
        if (-not $ok) { Stop-Verify "waited ${Timeout}s for $goal" }
        Write-ActionLog "wait $goal after $([int]$clock.Elapsed.TotalMilliseconds)ms"
        "saw $goal"
    }
    'cli' {
        if (-not $Label) { Stop-Verify 'cli needs -Label' }
        $env:UMAYADO_MODELS = $State.models
        Push-Location $Work
        # One comma-separated string from `pwsh -File`, an array from inside PowerShell.
        $CliArgs = ($CliArgs -join ',') -split ','
        & "$Work\bin\umayado.exe" @CliArgs 1> "$script:Evidence\$Label.stdout.txt" 2> "$script:Evidence\$Label.stderr.txt"
        $code = $LASTEXITCODE
        Pop-Location
        "umayado.exe $($CliArgs -join ' ')`nexit $code" | Set-Content -LiteralPath "$script:Evidence\$Label.command.txt"
        Write-ActionLog "cli $Label exit=$code"
        Get-Content "$script:Evidence\$Label.stdout.txt", "$script:Evidence\$Label.stderr.txt"
        "exit $code"
        exit $code
    }
    'quit' {
        $p = Get-Gui
        if (-not $p) { Stop-Verify 'the GUI of this run is not running' }
        [void]$p.CloseMainWindow()
        if (-not $p.WaitForExit(15000)) { Stop-Verify 'the window did not close within 15 s' }
        Write-ActionLog "quit exit=$($p.ExitCode)"
        'closed'
    }
    'cleanup' {
        $p = Get-Gui
        if ($p) { [void]$p.CloseMainWindow(); [void]$p.WaitForExit(5000) }
        # Anything still running from this run's own staged folder, and nothing else.
        Get-RunProcesses | ForEach-Object { Stop-Process -Id $_.Id -Force; [void]$_.WaitForExit(5000) }
        if (Test-Path $Work) { Remove-Item -LiteralPath $Work -Recurse -Force }
        $State.pid = 0
        Save-State
        Write-ActionLog 'cleanup'
        "removed $Work"
        "evidence: $script:Evidence"
        Get-ChildItem $script:Evidence | ForEach-Object { "  $($_.Name) $($_.Length)" }
    }
}
exit 0
