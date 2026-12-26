<#
.SYNOPSIS
Unified Release launcher for the Falx Editor and static Web editor with project API.
.DESCRIPTION
Save your work first. By default this builds and starts the Windows desktop editor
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
    [switch]$ReadOnly
)
$ErrorActionPreference = 'Stop'

function Get-FalxProjectServer([string]$ServerExe) {
    # Recognize a legacy Vite child only when this repository's CLI is its parent.
    $owners = @(Get-NetTCPConnection -State Listen -LocalPort $Port -ErrorAction SilentlyContinue |
        Select-Object -ExpandProperty OwningProcess -Unique)
    if (!$owners.Count) { return }
    if ($owners.Count -eq 1) {
        $proc = Get-CimInstance Win32_Process -Filter "ProcessId=$($owners[0])"
        if ($proc.ExecutablePath -eq $ServerExe) {
            return @{ Cli = Get-Process -Id $proc.ProcessId }
        }
        if ($proc.Name -eq 'node.exe' -and $proc.CommandLine -match "\sengine/editor/ui/dev\.mjs\s+$Port\s") {
            $cli = Get-Process -Id $proc.ParentProcessId -ErrorAction SilentlyContinue
            if ($cli -and $cli.Path -eq $ServerExe) {
                return @{ Cli = $cli; Vite = Get-Process -Id $proc.ProcessId }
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
    $modeLabel = if ($NoOpen) { 'ServerOnly' } elseif ($Web) { 'Web' } else { 'Desktop' }
    $editorExe = Join-Path $PSScriptRoot 'dist/editor-win/FalxEditor.exe'
    $builtEditorExe = Join-Path $PSScriptRoot 'target/release/FalxEditor.exe'
    $serverExe = Join-Path $PSScriptRoot 'target/release/falx-cli.exe'
    $actionSummary = if ($launchDesktop) {
        "Rebuild and restart ($modeLabel) $editorExe (from $builtEditorExe) and $serverExe"
    } else {
        "Rebuild and restart ($modeLabel) $serverExe"
    }
    if (!$PSCmdlet.ShouldProcess("$Project on port $Port", $actionSummary)) { return }

    if ($launchDesktop) {
        Write-Host 'Building Windows editor (Release, target/)'
        & cargo build --locked --release -p falx-editor-win --target-dir target
        if ($LASTEXITCODE -ne 0) { throw "Windows editor build failed ($LASTEXITCODE)." }
    }

    $server = Get-FalxProjectServer -ServerExe $serverExe
    Write-Host "Stopping the previous project server on port $Port"
    if ($launchDesktop) {
        foreach ($editor in Get-Process -Name FalxEditor -ErrorAction SilentlyContinue) {
            if ($editor.Path -eq $editorExe) { Stop-FalxProcess $editor }
        }
    }
    if ($server) {
        Stop-FalxProcess $server.Cli
        if ($server.Vite -and !$server.Vite.WaitForExit(10000)) { throw "Vite did not release port $Port." }
    }

    Write-Host 'Building project server (Release, target/)'
    & cargo build --locked --release -p falx-cli --target-dir target
    if ($LASTEXITCODE -ne 0) { throw "Project server build failed ($LASTEXITCODE)." }

    if ($launchDesktop) {
        Write-Host 'Publishing and starting Windows editor'
        New-Item -ItemType Directory -Path (Split-Path -Parent $editorExe) -Force | Out-Null
        Copy-Item -LiteralPath $builtEditorExe -Destination $editorExe -Force
        Start-Process -FilePath $editorExe
    }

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
