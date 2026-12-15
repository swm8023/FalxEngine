[CmdletBinding()]
param([switch]$Release)
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath $PSScriptRoot
try {
    $options = @('run', '--locked', '-p', 'falx-cli', '--', 'build-editor-win')
    if ($PSBoundParameters['Debug']) {
        if ($Release) { throw 'Choose either -Debug or -Release.' }
        $options += '--debug'
    }
    & cargo @options
    if ($LASTEXITCODE -ne 0) { throw "Editor build failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}
