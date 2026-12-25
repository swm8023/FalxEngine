<#
.SYNOPSIS
Unified Release launcher for the Falx Editor and local project dev server.
.DESCRIPTION
Save your work first. By default this builds and starts the Windows desktop editor
(dist/editor-win/FalxEditor.exe) and the local Vite project dev server using Release
artifacts in the unified root target/ directory. Pass -Web to open the browser editor
instead, or -NoOpen to start only the project server. Press Ctrl+C to stop the server.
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
    [switch]$NoOpen
)
$ErrorActionPreference = 'Stop'

function Get-FalxDevServer([string]$ServerExe) {
    # Vite owns the public port in `editor` mode; falx-cli owns it directly in `serve` mode.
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
    $modeLabel = if ($launchDesktop) { 'Desktop' } elseif ($Web) { 'Web' } else { 'ServerOnly' }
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
        Write-Host '[1/5] Building Windows editor (Release, target/)'
        & cargo build --locked --release -p falx-editor-win --target-dir target
        if ($LASTEXITCODE -ne 0) { throw "Windows editor build failed ($LASTEXITCODE)." }

        $server = Get-FalxDevServer -ServerExe $serverExe
        Write-Host '[2/5] Stopping the previous desktop and project server'
        foreach ($editor in Get-Process -Name FalxEditor -ErrorAction SilentlyContinue) {
            if ($editor.Path -eq $editorExe) { Stop-FalxProcess $editor }
        }
        if ($server) {
            Stop-FalxProcess $server.Cli
            if ($server.Vite -and !$server.Vite.WaitForExit(10000)) { throw "Vite did not release port $Port." }
        }

        Write-Host '[3/5] Building project server (Release, target/)'
        & cargo build --locked --release -p falx-cli --target-dir target
        if ($LASTEXITCODE -ne 0) { throw "Project server build failed ($LASTEXITCODE)." }

        Write-Host '[4/5] Publishing and starting Windows editor'
        New-Item -ItemType Directory -Path (Split-Path -Parent $editorExe) -Force | Out-Null
        Copy-Item -LiteralPath $builtEditorExe -Destination $editorExe -Force
        Start-Process -FilePath $editorExe

        Write-Host "[5/5] Starting project server for $Project on port $Port"
        & $serverExe editor --project $Project --port $Port
        # Stop-Process returns -1 to this terminal when the next run replaces us.
        if ($LASTEXITCODE -eq -1) { Write-Host 'Project server stopped.' }
        elseif ($LASTEXITCODE -ne 0) { throw "Project server exited ($LASTEXITCODE)." }
    } else {
        $server = Get-FalxDevServer -ServerExe $serverExe
        Write-Host "[1/3] Stopping the previous project server on port $Port"
        if ($server) {
            Stop-FalxProcess $server.Cli
            if ($server.Vite -and !$server.Vite.WaitForExit(10000)) { throw "Vite did not release port $Port." }
        }

        Write-Host '[2/3] Building project server (Release, target/)'
        & cargo build --locked --release -p falx-cli --target-dir target
        if ($LASTEXITCODE -ne 0) { throw "Project server build failed ($LASTEXITCODE)." }

        $url = "http://127.0.0.1:$Port"
        Write-Host "[3/3] Starting project server ($modeLabel) for $Project on $url"
        if ($NoOpen) {
            & $serverExe editor --project $Project --port $Port
            if ($LASTEXITCODE -eq -1) { Write-Host 'Project server stopped.' }
            elseif ($LASTEXITCODE -ne 0) { throw "Project server exited ($LASTEXITCODE)." }
        } else {
            $proc = Start-Process -FilePath $serverExe -ArgumentList @('editor', '--project', $Project, '--port', "$Port") -NoNewWindow -PassThru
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
    }
} finally {
    Pop-Location
}
