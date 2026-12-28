import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync } from "node:fs";

const root = new URL("../../", import.meta.url);
const read = name => readFileSync(new URL(name, root), "utf8");

test("example launchers forward project and options to the shared Release launcher", () => {
  const launchers = readdirSync(root).filter(name => /^editor-.*\.cmd$/.test(name));
  assert.ok(launchers.includes("editor-after-the-rain.cmd"));
  for (const name of launchers) {
    const text = read(name);
    assert.ok(text.includes('set "SCRIPT=%~dp0restart_editor.ps1"'), name);
    const args = `-File "%SCRIPT%" -Project "examples/${name.slice(7, -4)}" %*`;
    for (const shell of ["powershell.exe", "pwsh.exe"]) {
      assert.ok(text.split(/\r?\n/).some(line => line.trimStart().startsWith(shell) && line.endsWith(args)), name);
    }
  }
  const script = read("restart_editor.ps1");
  assert.match(script, /'build', '--locked', '--release', '-p', 'falx-cli', '--target-dir', 'target'/);
  assert.match(script, /& \$serverExe build-editor-win --directory \$editorDir/);
  assert.match(script, /'editor', '--project', \$Project, '--port', "\$Port"/);
});

test("only the selected project server can release a locked CLI", { skip: process.platform !== "win32" }, () => {
  // Load just the decision functions. No launcher entry point, Cargo, server, port or process operations.
  const checks = String.raw`
    $ErrorActionPreference = 'Stop'
    $ast = [Management.Automation.Language.Parser]::ParseFile((Resolve-Path restart_editor.ps1), [ref]$null, [ref]$null)
    foreach ($item in $ast.EndBlock.Statements) {
        if ($item -is [Management.Automation.Language.FunctionDefinitionAst] -and
            $item.Name -in 'Resolve-FalxServerBuild','Get-FalxProjectServer','Stop-FalxProjectServer','Request-FalxEditorExit') {
            . ([scriptblock]::Create($item.Extent.Text))
        }
    }
    function Assert-Rejected($Action, $Pattern) {
        try { & $Action } catch { if ($_.Exception.Message -match $Pattern) { return } else { throw } }
        throw "Expected rejection matching $Pattern"
    }
    function Get-NetTCPConnection($State, $LocalPort) {
        if ($LocalPort -ne 8810) { throw 'Unexpected port' }
        [pscustomobject]@{ OwningProcess = $owner }
    }
    function Get-CimInstance { @{ ExecutablePath = $busy[$owner].Path; CommandLine = $command } }
    function Get-Process($Id, $Name) { if ($Name -eq 'FalxEditor') { $desktop } else { $busy[$Id] } }
    function Stop-FalxProcess { throw 'No real stops allowed' }
    $Port = 8810
    $owner = 0
    $command = 'falx-cli.exe editor --project scene --port 8810'
    $paths = 'host','x64'
    $busy = @([pscustomobject]@{Id=0; Path='host'}, [pscustomobject]@{Id=1; Path='host'}, [pscustomobject]@{Id=2; Path='x64'})
    $server = Get-FalxProjectServer $paths
    $plan = Resolve-FalxServerBuild $paths $server $busy[0..1]
    if ($plan.Path -ne 'x64' -or $plan.Reclaim) { throw 'Expected the free alternate target' }
    Assert-Rejected { Resolve-FalxServerBuild $paths $server $busy } 'Both Release CLI'
    $plan = Resolve-FalxServerBuild $paths $server $busy[0,2]
    if ($plan.Path -ne 'host' -or !$plan.Reclaim) { throw 'Expected to reclaim only the selected server' }
    $owner = 1
    Assert-Rejected { Stop-FalxProjectServer $server $paths } 'changed owners'
    foreach ($command in 'falx-cli.exe serve-cloud --directory cloud', 'falx-cli.exe serve --directory static') {
        Assert-Rejected { Get-FalxProjectServer $paths } 'another service'
    }
    $desktop = [pscustomobject]@{Path='desktop'; HasExited=$false}
    $desktop | Add-Member ScriptMethod CloseMainWindow { $true }
    $desktop | Add-Member ScriptMethod WaitForExit { $false }
    Assert-Rejected { Request-FalxEditorExit 'desktop' } 'Save and close'
    Assert-Rejected { Request-FalxEditorExit 'desktop' -AllowClose } 'did not close'
  `;
  execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", checks], { cwd: root, windowsHide: true });
});
