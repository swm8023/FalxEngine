<#
.SYNOPSIS
Build and restart the Windows editor and the Vite project server in Release.
.DESCRIPTION
Save your work first. This stops FalxEditor.exe from this checkout's dist/editor-win
and replaces the local dev server on the selected port. Server logs stay in this
terminal. Press Ctrl+C to stop the server.
.EXAMPLE
.\restart_editor.ps1
.EXAMPLE
.\restart_editor.ps1 -Project examples/small-scene -Port 8811
#>
[CmdletBinding(SupportsShouldProcess)]
param(
    [string]$Project,
    [ValidateRange(1, 65535)][int]$Port = 8810
)
$ErrorActionPreference = 'Stop'

function Get-FalxDevServer {
    # Vite owns the public port. Its parent falx-cli owns the project and Vite's stdin.
    $owners = @(Get-NetTCPConnection -State Listen | Where-Object LocalPort -eq $Port |
        Select-Object -ExpandProperty OwningProcess -Unique)
    if (!$owners.Count) { return }
    if ($owners.Count -eq 1) {
        $vite = Get-CimInstance Win32_Process -Filter "ProcessId=$($owners[0])"
        if ($vite.Name -eq 'node.exe' -and $vite.CommandLine -match "\sengine/editor/ui/dev\.mjs\s+$Port\s") {
            $cli = Get-Process -Id $vite.ParentProcessId
            if ($cli.Path -in @($serverExe, (Join-Path $PSScriptRoot 'target/debug/falx-cli.exe'))) {
                return @{ Cli = $cli; Vite = Get-Process -Id $vite.ProcessId }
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

Push-Location -LiteralPath $PSScriptRoot
try {
    if (!$Project) {
        $Project = if (Test-Path -LiteralPath 'examples/college-office/project.toml') {
            'examples/college-office'
        } else { 'examples/small-scene' }
    }
    if (!(Test-Path -LiteralPath (Join-Path $Project 'project.toml') -PathType Leaf)) {
        throw "Missing project.toml in $Project."
    }
    $editorExe = Join-Path $PSScriptRoot 'dist/editor-win/FalxEditor.exe'
    $serverExe = Join-Path $PSScriptRoot 'target/release/falx-cli.exe'
    $editorTarget = 'target/editor-win'
    if (!$PSCmdlet.ShouldProcess("$Project on port $Port", "Rebuild and restart $editorExe and $serverExe")) { return }

    # The CLI and desktop build falx-editor with different features. Keep their
    # artifacts separate, and leave the running dist copy untouched during the build.
    Write-Host '[1/5] Building Windows editor (Release)'
    & cargo build --locked --release -p falx-editor-win --target-dir $editorTarget
    if ($LASTEXITCODE -ne 0) { throw "Windows editor build failed ($LASTEXITCODE)." }

    $server = Get-FalxDevServer
    Write-Host '[2/5] Stopping the previous desktop and project server'
    foreach ($editor in Get-Process -Name FalxEditor -ErrorAction SilentlyContinue) {
        if ($editor.Path -eq $editorExe) { Stop-FalxProcess $editor }
    }
    if ($server) {
        Stop-FalxProcess $server.Cli
        if (!$server.Vite.WaitForExit(10000)) { throw "Vite did not release port $Port." }
    }

    Write-Host '[3/5] Building project server (Release)'
    & cargo build --locked --release -p falx-cli --target-dir target
    if ($LASTEXITCODE -ne 0) { throw "Project server build failed ($LASTEXITCODE)." }

    Write-Host '[4/5] Publishing and starting Windows editor'
    New-Item -ItemType Directory -Path (Split-Path -Parent $editorExe) -Force | Out-Null
    Copy-Item -LiteralPath "$editorTarget/release/FalxEditor.exe" -Destination $editorExe -Force
    Start-Process -FilePath $editorExe

    Write-Host "[5/5] Starting project server for $Project on port $Port"
    & $serverExe editor --project $Project --port $Port
    # Stop-Process returns -1 to this terminal when the next run replaces us.
    if ($LASTEXITCODE -eq -1) { Write-Host 'Project server stopped.' }
    elseif ($LASTEXITCODE -ne 0) { throw "Project server exited ($LASTEXITCODE)." }
} finally {
    Pop-Location
}
