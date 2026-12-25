<#
.SYNOPSIS
Build the Windows x64 Falx Editor (shared-runtime) via Release falx-cli.
#>
[CmdletBinding()]
param(
    [switch]$Release,
    [string]$Directory
)
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath $PSScriptRoot
try {
    $options = @('run', '--locked', '--release', '-p', 'falx-cli', '--', 'build-editor-win')
    if ($Directory) {
        $options += @('--directory', $Directory)
    }
    & cargo @options
    if ($LASTEXITCODE -ne 0) { throw "Editor build failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}
