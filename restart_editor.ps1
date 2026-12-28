<#
.SYNOPSIS
Unified Release launcher for the Falx Editor and static Web editor with project API.
.DESCRIPTION
Save your work and close this checkout's desktop editor before republishing it,
or use -RestartDesktop to request a normal close of its sole running instance.
By default this builds and starts the Windows desktop editor with its shared runtime
(dist/editor-win/FalxEditor.exe) and the static Web editor with the project API using Release
artifacts in the unified root target/ directory. Pass -Web to open the browser editor
instead, or -NoOpen to start only the project server. Press Ctrl+C to stop the server.
Use -Loopback -ReadOnly for a local preview. The CLI precompresses the UI and Web runtime
on every launch and reuses cached encodings of unchanged files.
.EXAMPLE
.\restart_editor.ps1
.EXAMPLE
.\restart_editor.ps1 -Project examples/small-scene -Port 8811
.EXAMPLE
.\restart_editor.ps1 -Project examples/starfall-front -Web -Port 8816
#>
[CmdletBinding(SupportsShouldProcess)]
param(
    [string]$Project,
    [ValidateRange(1, 65535)][int]$Port = 8810,
    [switch]$Web,
    [switch]$NoOpen,
    [switch]$Loopback,
    [switch]$ReadOnly,
    [switch]$RestartDesktop
)
$ErrorActionPreference = 'Stop'

function Get-FalxProjectServer([string[]]$ServerExes) {
    # Recognize a legacy Vite child only when this repository's CLI is its parent.
    $owners = @(Get-NetTCPConnection -State Listen -LocalPort $Port -ErrorAction SilentlyContinue |
        Select-Object -ExpandProperty OwningProcess -Unique)
    if (!$owners.Count) {
        # A denied CIM query also returns no rows. Never treat an unidentified
        # listener as a free port or connect the browser to that listener.
        $network = [Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties()
        if ($network.GetActiveTcpListeners().Port -contains $Port) {
            throw "Cannot identify the service on port $Port. Choose a different -Port."
        }
        return
    }
    if ($owners.Count -eq 1) {
        $proc = Get-CimInstance Win32_Process -Filter "ProcessId=$($owners[0])"
        $listener = Get-Process -Id $owners[0]
        # A cloud or static-only server may use the same executable.
        if ($ServerExes -contains $listener.Path -and $listener.Path -eq $proc.ExecutablePath -and
            ($proc.CommandLine -notmatch '\s--directory\s' -or $proc.CommandLine -match '\s--project\s') -and
            $proc.CommandLine -match '^\s*(?:"[^"]+"|\S+)(?:\s+(?:editor|serve|--project|--port|--host|--read-only)(?:\s|$)|\s*$)') {
            return @{ Cli = $listener; Started = $listener.StartTime }
        }
        if ($proc.Name -eq 'node.exe' -and $proc.CommandLine -match "\sengine/editor/ui/dev\.mjs\s+$Port(\s|$)") {
            $cli = Get-Process -Id $proc.ParentProcessId -ErrorAction SilentlyContinue
            if ($cli -and $ServerExes -contains $cli.Path -and $cli.StartTime -le $listener.StartTime) {
                return @{ Cli = $cli; Started = $cli.StartTime; Vite = $listener }
            }
        }
    }
    throw "Port $Port is in use by another service. Choose a different -Port."
}

function Stop-FalxProcess([System.Diagnostics.Process]$Process) {
    if ($Process.HasExited) { return }
    Stop-Process -InputObject $Process -Force
    if (!$Process.WaitForExit(10000)) { throw "Timed out stopping PID $($Process.Id)." }
}

function Stop-FalxProjectServer($Previous, [string[]]$ServerExes) {
    # A build may take minutes. A new process on the same port was never
    # selected for restart, even if it is another copy of our own CLI.
    $current = Get-FalxProjectServer -ServerExes $ServerExes
    if (!$current) { return }
    if (!$Previous -or $Previous.Cli.HasExited -or $current.Cli.Id -ne $Previous.Cli.Id -or
        $current.Started -ne $Previous.Started -or $current.Vite.Id -ne $Previous.Vite.Id) {
        throw "Port $Port changed owners. Retry or choose a different -Port."
    }
    Write-Host "Stopping the previous project server on port $Port"
    Stop-FalxProcess $Previous.Cli
    if ($Previous.Vite -and !$Previous.Vite.WaitForExit(10000)) { throw "Vite did not release port $Port." }
}

function Resolve-FalxServerBuild([string[]]$ServerExes, $Server, [object[]]$Busy) {
    # Prefer a free Release binary so a failed build doesn't take the current server offline.
    foreach ($candidate in $ServerExes) {
        if ($Busy.Path -notcontains $candidate) { return @{ Path = $candidate; Reclaim = $false } }
    }
    if (!$Server -or ($Busy | Where-Object { $_.Path -eq $Server.Cli.Path -and $_.Id -ne $Server.Cli.Id })) {
        throw "Both Release CLI paths are in use. Stop one project's server in its own terminal and retry."
    }
    # Only this port's old server is preventing a rebuild of its binary.
    return @{ Path = $Server.Cli.Path; Reclaim = $true }
}

function Request-FalxEditorExit([string]$EditorExe, [switch]$AllowClose) {
    # The desktop client connects independently and may have unsaved work on another server.
    $running = @(Get-Process -Name FalxEditor -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $EditorExe })
    if (!$running.Count) { return }
    if (!$AllowClose -or $running.Count -ne 1) {
        throw "Save and close $EditorExe before updating its runtime. Use -RestartDesktop for one instance, or -Web or -NoOpen on a free port."
    }
    $editor = $running[0]
    if (!$editor.HasExited -and (!$editor.CloseMainWindow() -or !$editor.WaitForExit(30000))) {
        throw "The desktop editor did not close. Save your work and close it before retrying."
    }
}

function Test-LocalEditorReady([string]$Url) {
    $uri = "$Url/api/editor/capabilities"
    try {
        if ($PSVersionTable.PSVersion.Major -ge 7) {
            $caps = Invoke-RestMethod -Uri $uri -TimeoutSec 2 -NoProxy
            return ($caps.protocol -eq 1)
        }
        $request = [Net.HttpWebRequest]::Create($uri)
        $request.Timeout = 2000
        $request.ReadWriteTimeout = 2000
        $request.Proxy = [Net.GlobalProxySelection]::GetEmptyWebProxy()
        $response = $request.GetResponse()
        try {
            $reader = [IO.StreamReader]::new($response.GetResponseStream())
            try {
                $caps = $reader.ReadToEnd() | ConvertFrom-Json
                return ($caps.protocol -eq 1)
            } finally { $reader.Dispose() }
        } finally { $response.Dispose() }
    } catch {
        return $false
    }
}

Push-Location -LiteralPath $PSScriptRoot
try {
    if (!$Project) {
        $Project = if (Test-Path -LiteralPath 'examples/college-office/project.toml' -PathType Leaf) {
            'examples/college-office'
        } else { 'examples/small-scene' }
    }
    if (!(Test-Path -LiteralPath (Join-Path $Project 'project.toml') -PathType Leaf)) {
        throw "Missing project.toml in $Project. Ensure this example exists locally before launching."
    }

    $launchDesktop = !$Web -and !$NoOpen
    if ($RestartDesktop -and !$launchDesktop) { throw "-RestartDesktop cannot be combined with -Web or -NoOpen." }
    $modeLabel = if ($NoOpen) { 'ServerOnly' } elseif ($Web) { 'Web' } else { 'Desktop' }
    $editorDir = Join-Path $PSScriptRoot 'dist/editor-win'
    $editorExe = Join-Path $editorDir 'FalxEditor.exe'
    $windowsTarget = 'x86_64-pc-windows-msvc'
    $serverExes = @(
        (Join-Path $PSScriptRoot 'target/release/falx-cli.exe')
        (Join-Path $PSScriptRoot "target/$windowsTarget/release/falx-cli.exe")
    )
    $actionSummary = if ($launchDesktop) {
        "Publish $editorExe with its shared runtime and restart the Release project server ($modeLabel)"
    } else {
        "Rebuild and restart the Release project server ($modeLabel)"
    }
    if ($RestartDesktop) { $actionSummary = "Request a normal close of this checkout's sole desktop editor. $actionSummary" }
    if (!$PSCmdlet.ShouldProcess("$Project on port $Port", $actionSummary)) { return }

    $server = Get-FalxProjectServer -ServerExes $serverExes
    $busy = @(Get-Process -Name falx-cli -ErrorAction SilentlyContinue)
    $build = Resolve-FalxServerBuild $serverExes $server $busy
    $serverExe = $build.Path
    if ($launchDesktop) { Request-FalxEditorExit $editorExe -AllowClose:$RestartDesktop }
    if ($build.Reclaim) {
        Stop-FalxProjectServer $server $serverExes
        $server = $null
    }

    Write-Host "Building project server ($serverExe)"
    $buildArgs = @('build', '--locked', '--release', '-p', 'falx-cli', '--target-dir', 'target')
    if ($serverExe -eq $serverExes[1]) { $buildArgs += @('--target', $windowsTarget) }
    & cargo @buildArgs
    if ($LASTEXITCODE -ne 0) { throw "Project server build failed ($LASTEXITCODE)." }

    if ($launchDesktop) {
        # A newly opened instance was never selected for restart.
        Request-FalxEditorExit $editorExe
        Write-Host "Publishing the Windows editor and shared runtime to $editorDir"
        & $serverExe build-editor-win --directory $editorDir
        if ($LASTEXITCODE -ne 0) { throw "Windows editor build failed ($LASTEXITCODE)." }
    }
    Stop-FalxProjectServer $server $serverExes
    if ($launchDesktop) { Start-Process -FilePath $editorExe }

    # The CLI builds and precompresses dist/editor before serving the UI and project API.
    $serverArgs = @('editor', '--project', $Project, '--port', "$Port")
    if ($Loopback) { $serverArgs += @('--host', '127.0.0.1') }
    if ($ReadOnly) { $serverArgs += '--read-only' }
    $url = "http://127.0.0.1:$Port"
    Write-Host "Building and serving the static Web editor ($modeLabel) for $Project on $url with Brotli and gzip"
    if (!$Web -or $NoOpen) {
        & $serverExe @serverArgs
        # Stop-Process returns -1 to this terminal when the next run replaces us.
        if ($LASTEXITCODE -eq -1) { Write-Host 'Project server stopped.' }
        elseif ($LASTEXITCODE -ne 0) { throw "Project server exited ($LASTEXITCODE)." }
    } else {
        # Start-Process joins ArgumentList, so quote paths containing spaces.
        $serverArgs[2] = '"' + $Project + '"'
        $proc = Start-Process -FilePath $serverExe -ArgumentList $serverArgs -WindowStyle Hidden -PassThru
        $opened = $false
        try {
            while (!$proc.HasExited) {
                if (!$opened -and (Test-LocalEditorReady -Url $url)) {
                    Start-Process -FilePath "$url/"
                    $opened = $true
                }
                Start-Sleep -Milliseconds 350
            }
            if ($proc.ExitCode -eq -1) { Write-Host 'Project server stopped.' }
            elseif ($proc.ExitCode -ne 0) { throw "Project server exited ($($proc.ExitCode))." }
        } finally {
            if (!$proc.HasExited) { Stop-FalxProcess $proc }
        }
    }
} finally {
    Pop-Location
}
