# Run with pwsh from the candidate. Without -Baseline only this tree is used.
#   ./engine/tools/cell-layout-benchmark.ps1 -Run smoke -Rounds 1
#   ./engine/tools/cell-layout-benchmark.ps1 -Run paired -Baseline <8868cc49 tree> -Rounds 3
# Use -ReportOnly with the same arguments to re-read the original logs.
# rounds.csv contains individual observations. summary.csv compares medians
# and ranges. ChangePct is (v8/v7 - 1) * 100. Missing stages stay blank.
# Frame times cover camera, installation, simulation and draining outputs.
# First-frame and coverage wall clocks include host reads and test checks.
# The monitor's setup clock covers the app, route and file reader before frame 1.
# Mount clocks overlap prepare and structure. Probe timings are inclusive.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9_-]*$')][string]$Run,
    [string]$Baseline,
    [ValidateRange(1, 100)][int]$Rounds = 3,
    [switch]$ReportOnly
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$candidate = (Resolve-Path -LiteralPath "$PSScriptRoot/../..").Path
$logs = "build/verification/ecs-cell-layout/$Run"

function Get-CityTree([string]$Path, [int]$Version) {
    $root = (Resolve-Path -LiteralPath $Path).Path
    $head = git -C $root rev-parse HEAD
    if ($LASTEXITCODE -or (git -C $root rev-parse --show-prefix) -or
        ($Version -eq 7 -and ($root -eq $candidate -or $head -ne '8868cc495bec56876764a530097ffc99ba712d47'))) {
        throw "Unexpected v$Version revision at $root"
    }
    [pscustomobject]@{
        Root = $root
        Head = $head
        Version = $Version
        Log = Join-Path $root $logs
        Probe = Join-Path $root "$logs/diagnostic"
    }
}

# The extra clocks only exist in a disposable copy. A changed call site must fail loudly.
function Edit-CityProbe([string]$Path, [string]$Pattern, [string]$Replacement) {
    $source = [IO.File]::ReadAllText($Path)
    if ([regex]::Matches($source, $Pattern).Count -ne 1) { throw "Expected one $Pattern in $Path" }
    [IO.File]::WriteAllText($Path, [regex]::Replace($source, $Pattern, $Replacement))
}

function New-CityProbe($Tree) {
    $files = git -C $Tree.Root -c core.quotepath=false ls-files -- Cargo.toml Cargo.lock engine
    if ($LASTEXITCODE) { throw 'Cannot enumerate benchmark sources' }
    foreach ($file in $files) {
        $dest = Join-Path $Tree.Probe $file
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($dest))
        [IO.File]::Copy((Join-Path $Tree.Root $file), $dest)
    }
    $runtime = Join-Path $Tree.Probe 'engine/runtime'
    $test = Join-Path $runtime 'tests/city_roam.rs'
    $common = Join-Path $candidate 'engine/runtime/tests/city_roam'
    # The stock monitor uses virtual assets. Bind the same disk reader and
    # check it consumed all 64 maps before accepting the system samples.
    Edit-CityProbe "$runtime/tests/city_roam/files.rs" 'dir: root\.join\(' 'dir: Path::new(env!("CITY_TREE")).join('
    Edit-CityProbe "$runtime/tests/city_roam/files.rs" 'pub fn new\(root: &Path\)' 'pub fn new(_root: &Path)'
    Edit-CityProbe $test 'let \(mut r, route\) = if dense' 'let boot = Instant::now(); $0'
    Edit-CityProbe $test 'r\.app\.ecs_monitor\(true\)\.unwrap\(\);' @'
r.host.files = Some(files::Files::new(std::path::Path::new(env!("CITY_TREE"))));
    let setup = boot.elapsed();
    falx_runtime::city_timers::reset();
    let mut mounted_rows = 0;
    r.app.ecs_monitor(true).unwrap();
'@
    Edit-CityProbe $test 'r\.advance\(step.phase, step.point, dense\);' @'
$0
            mounted_rows += r.app.worlds[&WORLD].streaming_state().unwrap().mount_stats.mounted_entities;
'@
    Edit-CityProbe $test 'assert_eq!\(observed, route\.len\(\)\);' @'
$0
    r.host.files.as_ref().unwrap().report();
    println!("monitor frames={observed} mounted_rows={mounted_rows} setup={setup:?}");
    falx_runtime::city_timers::report();
'@
    [IO.File]::Copy("$common/timers.rs", "$runtime/city_timers.rs")
    [IO.File]::AppendAllText("$runtime/lib.rs", [Environment]::NewLine + '#[cfg(feature = "ecs-monitor")] pub mod city_timers;')
    function Add-CityTimer([string]$File, [string]$Function, [string]$Counter) {
        Edit-CityProbe "$runtime/$File.rs" "\bfn $Function\s*\([^{}]*?\{" ('$0
        #[cfg(feature = "ecs-monitor")]
        let _clock = crate::city_timers::' + $Counter + '.start();')
    }
    Add-CityTimer 'scene/mesh_descriptors' 'remap' 'MODEL_REMAP'
    Add-CityTimer 'scene/hierarchy' 'propagate_mounted' 'PROPAGATE'
    Add-CityTimer 'scene/scene' 'unmount_siblings' 'UNMOUNT'
    if ($Tree.Version -eq 8) {
        Add-CityTimer 'scene/hierarchy' 'attach_ordered' 'ATTACH'
        Add-CityTimer 'ecs/world/column_batch' 'spawn_next' 'WRITE_BATCH'
    } else {
        # v7 spawns rows with ChildOf and then installs models individually.
        # The installer includes MODEL_REMAP. There is no column writer.
        Add-CityTimer 'scene/streaming/cell_models' 'install_cell_models' 'INSTALL_MODELS'
        # Only the isolated heap process needs this test-only backport, with
        # all monitor code compiled out. Timing, Cook and GPU stay stock.
        [IO.File]::Copy("$common/memory.rs", "$runtime/tests/city_roam/memory.rs", $true)
        Edit-CityProbe $test 'self\.samples\.frame\(phase, before\);' 'self.samples.frame(phase, before, app);'
    }
}

function Wait-CityIdle {
    while (Get-Process -Name cargo,rustc,link,cl,clang,lld-link,city_cook-*,city_roam-*,city_gpu-* -ErrorAction SilentlyContinue) {
        Start-Sleep -Seconds 5
    }
}

function Invoke-CityTest($Tree, [string]$Name, [int]$Round) {
    $probe = $Name -eq 'city_hlod_ecs_timings' -or ($Tree.Version -eq 7 -and $Name -eq 'city_hlod_heap')
    $options = switch ($Name) {
        'city_cook'             { '-p','falx-build','--test','city_cook' }
        'city_verify'           { '-p','falx-build','--test','city_cook' }
        'city_hlod_files_gpu'   { '-p','falx-shader-build','--features','city-gpu','--test','city_gpu' }
        'city_hlod_ecs_timings' { '-p','falx-runtime','--features','ecs-monitor','--test','city_roam' }
        default                 { '-p','falx-runtime','--test','city_roam' }
    }
    $log = Join-Path $Tree.Log "$Round-$Name.log"
    $program = 'cargo'
    $arguments = @('test','--release','--locked') + $options
    $filter = '--ignored','--exact',$Name,'--nocapture','--test-threads=1'
    # A copied Cargo workspace can reuse the original package's output name.
    # Build diagnostic executables first and save them outside the shared cache.
    $binary = Join-Path $Tree.Log "$Name.exe"
    if (!$Round) {
        $arguments += '--no-run'
        if ($probe) { $arguments += '--manifest-path',"$($Tree.Probe)/Cargo.toml",'--message-format=json' }
    } elseif ($probe) {
        $program = $binary
        $arguments = $filter
    } else {
        $arguments += @('--') + $filter
    }
    Write-Host "v$($Tree.Version) round $Round $Name"
    Push-Location -LiteralPath $Tree.Root
    try {
        $env:CARGO_TARGET_DIR = Join-Path $Tree.Root 'target'
        $env:CITY_TREE = $Tree.Root
        $env:FALX_CITY_TRACE = '1'
        if ($Round) { Wait-CityIdle }
        "$(Get-Date -Format o) $program $arguments" | Add-Content -LiteralPath "$($Tree.Log)/commands.txt"
        $arguments = $arguments | ForEach-Object { '"{0}"' -f $_ }
        $process = Start-Process -FilePath $program -ArgumentList $arguments -PassThru -WindowStyle Hidden -RedirectStandardOutput $log -RedirectStandardError "$log.stderr"
        $overlap = $false
        while (!$process.WaitForExit(1000)) {
            if ($Round -and (Get-Process -Name rustc,link,cl,clang,lld-link -ErrorAction SilentlyContinue)) {
                $overlap = $true
            }
        }
        $process.WaitForExit()
        if ($process.ExitCode -or ($Round -and !(Select-String -LiteralPath $log -Quiet -Pattern 'test result: ok\. 1 passed; 0 failed; 0 ignored;'))) {
            Get-Content -LiteralPath $log,"$log.stderr" -Tail 30
            throw "Missing or failed test in $log"
        }
        if ($Round -and ($overlap -or (Select-String -LiteralPath "$log.stderr" -Quiet -Pattern '^\s*Compiling '))) {
            "Compiler activity during $Name at $(Get-Date -Format o)" | Set-Content -LiteralPath "$($Tree.Log)/$Round-invalid.txt"
            throw "Compiler activity during sampling. Discard the run at $log"
        }
        if (!$Round -and $probe) {
            $artifacts = @(Get-Content -LiteralPath $log | Where-Object { $_ -match '"name":"city_roam"' } |
                ConvertFrom-Json | Where-Object {
                $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'city_roam' -and $_.executable
            })
            if ($artifacts.Count -ne 1) { throw "Missing diagnostic executable in $log" }
            [IO.File]::Copy($artifacts[0].executable, $binary)
        }
    } finally { Pop-Location }
}

$trees = @(
    if ($Baseline) {
        if ($Rounds -lt 3) { throw 'A paired comparison requires at least three rounds' }
        Get-CityTree $Baseline 7
    }
    Get-CityTree $candidate 8
)
$tests = 'city_cook','city_hlod_files','city_verify','city_hlod_heap','city_hlod_files_gpu','city_hlod_ecs_timings'
if (!$ReportOnly) {
    $oldTarget = $env:CARGO_TARGET_DIR
    $oldTrace = $env:FALX_CITY_TRACE
    $oldTree = $env:CITY_TREE
    try {
        foreach ($tree in $trees) {
            if (Test-Path -LiteralPath $tree.Log) { throw "Use a fresh -Run name. Existing log $($tree.Log)" }
            New-CityProbe $tree
            @(
                "head=$($tree.Head) version=$($tree.Version) logical_cpus=$([Environment]::ProcessorCount)"
                "cpu=$((Get-ItemProperty 'HKLM:\HARDWARE\DESCRIPTION\System\CentralProcessor\0' -Name ProcessorNameString).ProcessorNameString)"
                "OS=$([Environment]::OSVersion) RUSTFLAGS=$env:RUSTFLAGS"
                "rounds=$Rounds pc Play default multi_threaded single-threaded play/frame executors test_threads=1 dt=1/60 frames=1168"
                "Fresh process after Cook. No page cache flush. Heap, Vulkan and ECS Monitor run separately."
                rustc -Vv
            ) | Set-Content -LiteralPath "$($tree.Log)/environment.txt"
            if ($tree.Version -eq 7) { Invoke-CityTest $tree 'city_hlod_heap' 0 }
            foreach ($test in 'city_hlod_ecs_timings','city_cook','city_hlod_files','city_hlod_files_gpu') {
                Invoke-CityTest $tree $test 0
            }
        }
        foreach ($round in 1..$Rounds) {
            foreach ($tree in $trees) {
                foreach ($test in $tests) { Invoke-CityTest $tree $test $round }
                if ($tree.Version -eq 8) { Invoke-CityTest $tree 'city_hlod_file_progress' $round }
            }
        }
    } finally {
        $env:CARGO_TARGET_DIR = $oldTarget
        $env:FALX_CITY_TRACE = $oldTrace
        $env:CITY_TREE = $oldTree
    }
}

# Duration's Debug format chooses units by magnitude. Keep every process in its
# own namespace. In particular, never pool monitor/heap/graphics frames with ECS.
function Read-CityRound($Tree, [int]$Round) {
    $metrics = @{}
    function Read-CityFields([string]$Prefix, [string]$Line) {
        foreach ($field in [regex]::Matches($Line, '(\w+)=([\d.]+)(ns|µs|ms|s)?(?=\s|$)')) {
            $key = "$Prefix.$($field.Groups[1].Value)"
            $number = [double]$field.Groups[2].Value
            $unit = $field.Groups[3].Value
            if ($unit) {
                $number *= @{ ns = 1e-6; 'µs' = 1e-3; ms = 1; s = 1000 }[$unit]
                $key += '_ms'
            }
            $metrics[$key] = $number
        }
    }
    $path = Join-Path $Tree.Log "$Round-"
    if (Test-Path -LiteralPath ($path + 'invalid.txt')) { throw "Discarded measurement at $path" }
    foreach ($test in $tests) {
        if (!(Select-String -LiteralPath "$path$test.log" -Quiet -Pattern 'test result: ok\. 1 passed; 0 failed; 0 ignored;')) {
            throw "Incomplete run $path$test.log"
        }
    }
    $cook = Get-Content -LiteralPath ($path + 'city_cook.log')
    Read-CityFields 'cook' ($cook -match '^rows=\d+ generated=')
    $route = Get-Content -LiteralPath ($path + 'city_hlod_files.log')
    $frames = $route -match '^(phase,frame,|[a-z]+,\d+,)' | ConvertFrom-Csv
    if ($frames.Count -ne 1168 -or $metrics['cook.rows'] -ne 1577024) { throw "Wrong route or corpus at $path" }
    $slow = @($frames | Where-Object { [int]$_.us -gt 16666 })
    $slow | Export-Csv -NoTypeInformation -LiteralPath ($path + 'slow.csv')
    $metrics['ecs.over_60hz'] = $slow.Count
    foreach ($field in 'mounts','rows','oversize','unmounts','switches','commits','files','install','prepare','structure','mount_us') {
        $key = switch ($field) {
            { $_ -in 'install','prepare','structure' } { "$($field)_us" }
            'commits' { 'binding_commits' }
            default { $field }
        }
        $metrics["trace.$key"] = ($frames | Measure-Object -Property $field -Sum).Sum
    }
    foreach ($line in $route) {
        if ($line -match '^([a-z]+): n=\d+ median=') { Read-CityFields "frame_ms.$($Matches[1])" $line }
        elseif ($line -match '^files maps=') { Read-CityFields 'files' $line }
        elseif ($line -match '^columns reserved_rows=') { Read-CityFields 'columns' $line }
        elseif ($line -match '^startup=') { Read-CityFields 'start' $line }
        elseif ($line -match '^first coverage ') { Read-CityFields 'coverage' $line }
        elseif ($line -match '^checkpoint/cold ') { Read-CityFields 'cold' $line }
        elseif ($line -match '\bfirst=[\d.]') { Read-CityFields 'start' $line }
        elseif ($line -match '^warmup=|^unique_reads=') { Read-CityFields 'route' $line }
        elseif ($line -match '^(\w+): rows=') { Read-CityFields "checkpoint.$($Matches[1])" $line }
        elseif ($line -match '^activity/(\w+): .*=\[(\d+), (\d+), (\d+)\] fine=') {
            $metrics["moving.$($Matches[1]).min"] = [int]$Matches[2]
            $metrics["moving.$($Matches[1]).median"] = [int]$Matches[3]
            $metrics["moving.$($Matches[1]).max"] = [int]$Matches[4]
        }
    }
    $heap = Get-Content -LiteralPath ($path + 'city_hlod_heap.log')
    $heapFrames = $heap -match '^(phase,frame,|[a-z]+,\d+,)' | ConvertFrom-Csv
    if ($heapFrames.Count -ne $frames.Count) { throw "Incomplete heap trace at $path" }
    $metrics['heap.mounted_rows'] = ($heapFrames | Measure-Object -Property rows -Sum).Sum
    foreach ($line in $heap) {
        if ($line -match '^(heap|alloc|memory)/(still|boundary|fast|backtrack|drop) ') {
            Read-CityFields "$($Matches[1]).$($Matches[2])" $line
        }
        elseif ($line -match '^files maps=') { Read-CityFields 'heap.files' $line }
    }
    foreach ($line in Get-Content -LiteralPath ($path + 'city_hlod_ecs_timings.log')) {
        if ($line -match '^stage/(\w+) ') { Read-CityFields "probe.$($Matches[1])" $line }
        elseif ($line -match '^monitor frames=') { Read-CityFields 'probe' $line }
        elseif ($line -match '\bfiles maps=') { Read-CityFields 'probe.files' $line }
    }
    foreach ($line in Get-Content -LiteralPath ($path + 'city_hlod_files_gpu.log')) {
        if ($line -match '^(gpu|wall)/(\w+): n=') { Read-CityFields "vulkan_$($Matches[1])_ms.$($Matches[2])" $line }
        elseif ($line -match '^(\w+): city_px=(\d+)/(\d+)') { $metrics["pixels.$($Matches[1])"] = [int]$Matches[2] }
        elseif ($line -match '^files maps=') { Read-CityFields 'vulkan.files' $line }
    }
    if ($metrics['files.maps'] -ne 64 -or $metrics['probe.frames'] -ne $frames.Count -or
        $metrics['route.warmup'] + $metrics['route.complete_frames'] -ne $frames.Count) { throw "Missing disk samples at $path" }
    $required = 'probe.model_remap.ns','probe.propagate.ns','probe.unmount_siblings.ns','memory.still.peak_live','memory.fast.peak_inline',
        'cook.cook_ms','files.read_ms','files.unpack_ms','files.decode_ms','coverage.wall_ms','frame_ms.fast.p99','pixels.still'
    if ($Tree.Version -eq 8) {
        $required += 'probe.spawn_next.ns','probe.attach_ordered.ns'
        if ($metrics['columns.reserved_rows'] -ne $metrics['trace.rows']) { throw "Column workload mismatch at $path" }
        $progress = Get-Content -LiteralPath ($path + 'city_hlod_file_progress.log')
        if (!($progress -match '^test result: ok\. 1 passed;')) { throw "Missing lease audit at $path" }
        Read-CityFields 'resources' ($progress -match '^resources frames=')
        Read-CityFields 'resources.files' ($progress -match '^files maps=')
    } else {
        $required += 'probe.install_models.ns'
    }
    foreach ($key in $required) {
        if (!$metrics.ContainsKey($key)) { throw "Missing $key at $path" }
    }
    foreach ($process in 'probe','heap') {
        if ($metrics["$process.mounted_rows"] -ne $metrics['trace.rows'] -or
            $metrics["$process.files.raw"] -ne $metrics['files.raw']) {
            Write-Warning "$process differs from ECS in mounted rows or decoded bytes at $path"
        }
    }
    foreach ($key in $metrics.Keys) {
        [pscustomobject]@{ Version = $Tree.Version; Round = $Round; Metric = $key; Value = $metrics[$key] }
    }
}

$values = foreach ($round in 1..$Rounds) {
    foreach ($tree in $trees) { Read-CityRound $tree $round }
}
$outDir = Join-Path $candidate $logs
$values | Sort-Object Round,Metric,Version | Export-Csv -NoTypeInformation -LiteralPath "$outDir/rounds.csv"
# Nearest-rank median of the per-round values and full observed range.
$summary = foreach ($group in $values | Group-Object Metric) {
    $row = [ordered]@{ Metric = $group.Name; v7Min = $null; v7Median = $null; v7Max = $null; v8Min = $null; v8Median = $null; v8Max = $null; ChangePct = $null }
    foreach ($tree in $trees) {
        $v = $tree.Version
        $series = @($group.Group | Where-Object Version -eq $v | Select-Object -ExpandProperty Value | Sort-Object)
        if (!$series.Count) { continue }
        if ($series.Count -ne $Rounds) { throw "Missing v$v sample for $($group.Name)" }
        $row["v$($v)Min"] = $series[0]
        $row["v$($v)Median"] = $series[[Math]::Ceiling($Rounds / 2) - 1]
        $row["v$($v)Max"] = $series[-1]
    }
    if ($row.v7Median -and $null -ne $row.v8Median) {
        $row.ChangePct = [Math]::Round(100 * ($row.v8Median / $row.v7Median - 1), 2)
    }
    [pscustomobject]$row
}
$summary | Export-Csv -NoTypeInformation -LiteralPath "$outDir/summary.csv"
$summary | Where-Object Metric -match '^trace.rows$|^probe.mounted_rows$|^cook.total_ms$|^frame_ms\.(still|fast)\.' | Format-Table
Write-Host "Per-round counts and medians in $outDir"
