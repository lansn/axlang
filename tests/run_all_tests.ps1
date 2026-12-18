# axlang staged regression test (PowerShell edition, recommended on Windows;
# no Git Bash fork limitation).
#
# Usage:
#   .\tests\run_all_tests.ps1                      # Quick full run (skip Leak and Socket)
#   .\tests\run_all_tests.ps1 --Full               # Full run (include Leak and Socket, slower)
#   .\tests\run_all_tests.ps1 --Stage Run          # Run normal cases only (functional check)
#   .\tests\run_all_tests.ps1 --Stage Leak         # Memory-leak scan only (AX_TRACK_MEM, slow)
#   .\tests\run_all_tests.ps1 --Stage Neg          # Lex/Parse/Sema/Own negative cases only
#   .\tests\run_all_tests.ps1 --Stage Mod          # Module import tests only
#   .\tests\run_all_tests.ps1 --Stage Extra        # axc test / docgen / fmt / pkg-get only
#   .\tests\run_all_tests.ps1 -AxC "D:\...\axc.exe"  # specify compiler path
#
# Stages:
#   Run   tests/run/*.ax        Normal cases: axc run, compare output with .out
#   Leak  tests/run/*.ax        AX_TRACK_MEM=1 traced re-run, check leaked allocation / crash (slowest)
#   Neg   tests/lex|parse|sema|own Negative cases: axc check must error with EXPECT code
#   Mod   tests/mod/*           Module import tests
#   Extra axc test / docgen / fmt / pkg-get self-tests
#
[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [string]$AxC = "D:\Project\axlang\dist\axc.exe",

    [switch]$Quick = $true,   # default quick mode: skip Leak and Socket
    [switch]$Full,            # full mode: include Leak and Socket
    [string]$Stage,           # "" | Run | Leak | Neg | Mod | Extra
    [switch]$Timing,          # enable axc --timing for each axc run
    [switch]$SkipPrecompile,  # skip the initial axc compile-core warm-up
    [int]$ThrottleLimit = 4   # max concurrent axc jobs (throttle)
)

$ErrorActionPreference = 'Continue'
$PROJECT_DIR = "D:\Project\axlang"

if (-not (Test-Path $AxC)) {
    Write-Error "Compiler not found: $AxC"; exit 2
}

if ($Full) { $Quick = $false }

# shared counters
$script:PASS = 0; $script:FAIL = 0; $script:TOTAL = 0; $script:SKIP = 0

function ok([string]$msg)  { Write-Output "  [PASS] $msg"; $script:PASS++; $script:TOTAL++ }
function fail([string]$msg) { Write-Output "  [FAIL] $msg"; $script:FAIL++; $script:TOTAL++ }
function skip_([string]$msg) { Write-Output "  [SKIP] $msg"; $script:SKIP++; $script:TOTAL++ }

function norm([string]$s) {
    $s -replace "\r", "" -replace "`n\s*$", ""
}

# ---------- 并发辅助 ----------
# 等待直到运行中的 job 数低于限制（节流）
function Wait-ForThrottle {
    param([array]$Jobs, [int]$Limit)
    while (($Jobs | Where-Object { $_.State -eq 'Running' }).Count -ge $Limit) {
        Start-Sleep -Milliseconds 200
        $Jobs = $Jobs | Where-Object { $_.State -eq 'Running' }
    }
}

# 等待全部 job 完成
function Wait-ForAllJobs {
    param([array]$Jobs)
    while (($Jobs | Where-Object { $_.State -eq 'Running' }).Count -gt 0) {
        Start-Sleep -Milliseconds 200
    }
}

# ---------- Stage Run ----------
function stage_run() {
    Write-Output "=========================================="
    Write-Output "  Stage Run: normal cases (functional check)"
    Write-Output "=========================================="
    $skipNames = @("link_control_test.ax", "net_socket_test.ax", "console_input_test.ax")
    $expectRc2 = @("array_bounds.ax","int_overflow.ax","stack_overflow_test.ax","panic_test.ax",
        "classic_boundary_pass.ax","classic_div_zero_pass.ax","classic_array_safety_pass.ax",
        "classic_robustness_pass.ax")
    $files = Get-ChildItem -Path "$PROJECT_DIR\tests\run" -Filter "*.ax" |
        Where-Object { $_.Name -notin $skipNames }

    $jobs = @()
    $fileMeta = @()

    foreach ($file in $files) {
        $name = $file.Name
        $outFile = $file.FullName -replace "\.ax$", ".out"
        if (-not (Test-Path $outFile)) { skip_ "$name (.out not found)"; continue }

        $expectRc = 0
        if ($name -in $expectRc2) { $expectRc = 2 }

        $testDir = $file.DirectoryName
        $extraFlags = ""
        if ($name -eq "stack_overflow_test.ax") { $extraFlags = "--stack-check" }

        # 节流：并发 job 不超过 ThrottleLimit
        Wait-ForThrottle -Jobs $jobs -Limit $ThrottleLimit

        $job = Start-Job -ScriptBlock {
            param($AxC, $name, $outFile, $expectRc, $testDir, $extraFlags, $Timing)

            $errFile = "$env:TEMP\ax_run_$name.err"
            $outTmp = "$env:TEMP\ax_run_$name.out"
            if (Test-Path $errFile) { Remove-Item $errFile -Force -ErrorAction SilentlyContinue }
            if (Test-Path $outTmp) { Remove-Item $outTmp -Force -ErrorAction SilentlyContinue }

            $env:AXC_TRACK_MEM = ""
            Push-Location $testDir
            $args = @($name)
            if ($extraFlags) { $args = @($extraFlags, $name) }
            if ($Timing) { $args += "--timing" }

            & $AxC run @args 2>$errFile >$outTmp
            $rc = $LASTEXITCODE
            Pop-Location

            [PSCustomObject]@{
                Name      = $name
                Rc        = $rc
                ExpectedRc = $expectRc
                OutFile   = $outFile
                OutTmp    = $outTmp
                ErrFile   = $errFile
            }
        } -ArgumentList $AxC, $name, $outFile, $expectRc, $testDir, $extraFlags, $Timing

        $jobs += $job
        $fileMeta += [PSCustomObject]@{ Job = $job; Name = $name }
    }

    # Wait for all parallel jobs to finish
    Wait-ForAllJobs -Jobs $jobs

    # Collect results in the main thread (ok/fail counters live here)
    foreach ($meta in $fileMeta) {
        $name = $meta.Name
        $result = Receive-Job $meta.Job
        Remove-Job $meta.Job -Force

        if ($result.Rc -ne $result.ExpectedRc) {
            fail "$name (axc run rc=$($result.Rc), expected $($result.ExpectedRc))"
            continue
        }

        $actual = Get-Content $result.OutTmp -Raw
        $expected = Get-Content $result.OutFile -Raw
        $actual = norm $actual; $expected = norm $expected
        if ($actual -eq $expected) {
            ok $name
            if ($Timing -and (Test-Path $result.ErrFile)) {
                $timingLines = Select-String -Path $result.ErrFile -Pattern "timing|ms"
                if ($timingLines) { Write-Output "    [TIMING] $name : $($timingLines -join ' | ')" }
            }
        } else {
            fail "$name (output mismatch)"
        }
    }
}

# ---------- Stage Leak ----------
function stage_leak() {
    Write-Output "=========================================="
    Write-Output "  Stage Leak: memory-leak scan (AX_TRACK_MEM=1)"
    Write-Output "=========================================="
    # net_socket_test/link_control_test: 需外部夹具，跳过
    # math_big.ax / math_test.ax：大数运算在 AX_TRACK_MEM 下分配追踪开销 O(n²)，单例耗时可达数十分钟，跳过（可手动单独验证）
    $skipNames = @("net_socket_test.ax", "link_control_test.ax", "math_big.ax", "math_test.ax")
    $leaky = 0; $crash = 0; $zero = 0; $skip = 0; $leakyList = @()
    $files = @(Get-ChildItem -Path "$PROJECT_DIR\tests\run" -Filter "*.ax" |
        Where-Object { $skipNames -notcontains $_.Name })

    $jobs = @()
    $fileMeta = @()

    foreach ($file in $files) {
        $name = $file.Name

        # 节流：并发 job 不超过 ThrottleLimit
        Wait-ForThrottle -Jobs $jobs -Limit $ThrottleLimit

        $job = Start-Job -ScriptBlock {
            param($AxC, $name, $fileDir, $Timing)

            $outTmp = "$env:TEMP\ax_leak_$name.out"
            if (Test-Path $outTmp) { Remove-Item $outTmp -Force -ErrorAction SilentlyContinue }

            $env:AXC_TRACK_MEM = "1"
            Push-Location $fileDir
            $args = @($name)
            if ($Timing) { $args += "--timing" }
            & $AxC run @args >$outTmp 2>&1
            $rc = $LASTEXITCODE
            Pop-Location

            Push-Location $fileDir
            & $AxC run $name >$null 2>&1
            Pop-Location
            $rc0 = $LASTEXITCODE
            $env:AXC_TRACK_MEM = ""

            $isCrash = ($rc -ne 0 -and $rc -ne $rc0)
            $leakCount = 0; $leakBytes = 0
            if (Test-Path $outTmp) {
                $content = Get-Content $outTmp -Raw -ErrorAction SilentlyContinue
                if ($content) {
                    $leakCount = (Select-String -Path $outTmp -Pattern "leaked " -SimpleMatch).Count
                    $m = [regex]::Match($content, "total leaked: (\d+) bytes")
                    if ($m.Success) { $leakBytes = [int]$m.Groups[1].Value }
                }
            }

            [PSCustomObject]@{
                Name      = $name
                Rc        = $rc
                Rc0       = $rc0
                IsCrash   = $isCrash
                LeakCount = $leakCount
                LeakBytes = $leakBytes
                OutTmp    = $outTmp
            }
        } -ArgumentList $AxC, $name, $file.DirectoryName, $Timing

        $jobs += $job
        $fileMeta += [PSCustomObject]@{ Job = $job; Name = $name }
    }

    # Wait for all parallel jobs to finish
    Wait-ForAllJobs -Jobs $jobs

    # Collect results in the main thread (counters live here)
    foreach ($meta in $fileMeta) {
        $name = $meta.Name
        $result = Receive-Job $meta.Job
        Remove-Job $meta.Job -Force

        if ($result.IsCrash) {
            $crash++
            Write-Output "    [CRASH] $name (trace rc=$($result.Rc) / normal rc=$($result.Rc0))"
        }
        elseif ($result.LeakCount -gt 0) {
            $leaky++
            $leakyList += "$name ($($result.LeakCount) alloc / $($result.LeakBytes) bytes)"
            Write-Output "    [LEAKY] $name ($($result.LeakCount) alloc / $($result.LeakBytes) bytes)"
        }
        else {
            $zero++
            Write-Output "    [OK] $name"
            if ($Timing -and (Test-Path $result.OutTmp)) {
                $timingLines = Select-String -Path $result.OutTmp -Pattern "timing|ms"
                if ($timingLines) { Write-Output "    [TIMING] $name : $($timingLines -join ' | ')" }
            }
        }
    }

    $script:TOTAL++
    Write-Output "  [INFO] leak scan: zero-leak $zero / leaky $leaky / crash $crash (skip $skip)"
    if ($crash -eq 0) { ok "traced mode no crash (drop semantics no double-free/UAF regression)" }
    else { fail "traced mode crashed $crash cases" }
    if ($leakyList.Count -gt 0) { Write-Output "  leaky list: $($leakyList -join ', ')" }
}

# ---------- Stage Neg ----------
function stage_neg() {
    Write-Output "=========================================="
    Write-Output "  Stage Neg: Lex/Parse/Sema/Own negative cases"
    Write-Output "=========================================="

    $negDirs = @(
        @{ Dir = "$PROJECT_DIR\tests\lex";   Label = "--- Lex negative cases (E1xxx) ---" },
        @{ Dir = "$PROJECT_DIR\tests\parse"; Label = "--- Parse negative cases (E2xxx) ---" },
        @{ Dir = "$PROJECT_DIR\tests\sema";  Label = "--- Sema negative cases (E3xxx/E4xxx) ---" },
        @{ Dir = "$PROJECT_DIR\tests\own";   Label = "--- Own negative cases (E3xxx) ---" }
    )

    foreach ($negDir in $negDirs) {
        $dir = $negDir.Dir
        $label = $negDir.Label
        if (-not (Test-Path $dir)) { continue }

        Write-Output $label

        $jobs = @()
        $fileMeta = @()
        $files = Get-ChildItem -Path $dir -Filter "*.ax"

        foreach ($file in $files) {
            $name = Split-Path $file -Leaf
            $axFile = $file.FullName

            # 节流
            Wait-ForThrottle -Jobs $jobs -Limit $ThrottleLimit

            $job = Start-Job -ScriptBlock {
                param($AxC, $name, $axFile)
                $firstLine = Get-Content $axFile -TotalCount 1
                $expect = ""
                if ($firstLine -match "EXPECT:\s*(E\d+)") { $expect = $matches[1] }
                $output = & $AxC check $axFile 2>&1
                $rc = $LASTEXITCODE
                [PSCustomObject]@{
                    Name   = $name
                    Expect = $expect
                    Rc     = $rc
                    Output = $output
                }
            } -ArgumentList $AxC, $name, $axFile

            $jobs += $job
            $fileMeta += [PSCustomObject]@{ Job = $job; Name = $name }
        }

        # Wait for all parallel jobs in this dir to finish
        Wait-ForAllJobs -Jobs $jobs

        # Collect results in the main thread (ok/fail counters live here)
        foreach ($meta in $fileMeta) {
            $name = $meta.Name
            $result = Receive-Job $meta.Job
            Remove-Job $meta.Job -Force

            $script:TOTAL++
            if ($result.Expect) {
                if ($result.Rc -ne 0 -and ($result.Output -like "*$($result.Expect)*")) {
                    ok "$name (got $($result.Expect))"
                } else {
                    fail "$name (expected $($result.Expect), rc=$($result.Rc))"
                    $result.Output | ForEach-Object { Write-Output "      $_" }
                }
            } else {
                ok "$name (no expected code, check status=$($result.Rc))"
            }
        }
    }
}

# ---------- Stage Mod ----------
function stage_mod() {
    Write-Output "=========================================="
    Write-Output "  Stage Mod: module import tests"
    Write-Output "=========================================="

    $modDir = "$PROJECT_DIR\tests\mod"
    $cases = @(
        @{ Dir = "$modDir\Mod-Basic";    Name = "Mod-Basic";    Type = "ok";   Expect = $null },
        @{ Dir = "$modDir\Mod-Builtin";  Name = "Mod-Builtin";  Type = "ok";   Expect = $null },
        @{ Dir = "$modDir\Mod-Generic";  Name = "Mod-Generic";  Type = "ok";   Expect = $null },
        @{ Dir = "$modDir\Mod-Cfg";      Name = "Mod-Cfg";      Type = "ok";   Expect = $null },
        @{ Dir = "$modDir\Mod-Cycle";    Name = "Mod-Cycle";    Type = "err";  Expect = "E3026" },
        @{ Dir = "$modDir\Mod-NegImport";Name = "Mod-NegImport";Type = "err";  Expect = "E3027" }
    )

    $jobs = @()
    $caseMeta = @()

    foreach ($c in $cases) {
        # 节流
        Wait-ForThrottle -Jobs $jobs -Limit $ThrottleLimit

        $job = Start-Job -ScriptBlock {
            param($AxC, $dir, $name, $type, $expect)
            $main = Join-Path $dir "main.ax"
            if ($type -eq "ok") {
                $output = & $AxC run $main 2>$null
                $rc = $LASTEXITCODE
            } else {
                $output = & $AxC check $main 2>&1
                $rc = $LASTEXITCODE
            }
            [PSCustomObject]@{
                Name   = $name
                Type   = $type
                Expect = $expect
                Rc     = $rc
                Output = $output
            }
        } -ArgumentList $AxC, $c.Dir, $c.Name, $c.Type, $c.Expect

        $jobs += $job
        $caseMeta += [PSCustomObject]@{ Job = $job; Name = $c.Name; Type = $c.Type; Expect = $c.Expect }
    }

    # Wait for all parallel jobs to finish
    Wait-ForAllJobs -Jobs $jobs

    # Collect results in the main thread (ok/fail counters live here)
    foreach ($meta in $caseMeta) {
        $name = $meta.Name
        $result = Receive-Job $meta.Job
        Remove-Job $meta.Job -Force

        $script:TOTAL++
        if ($meta.Type -eq "ok") {
            if ($result.Rc -eq 0) { ok $name } else { fail "$name (run exit code $($result.Rc))" }
        } else {
            if ($result.Rc -ne 0 -and ($result.Output -like "*$($meta.Expect)*")) { ok "$name (got $($meta.Expect))" }
            else { fail "$name (expected $($meta.Expect), rc=$($result.Rc))"; $result.Output | ForEach-Object { Write-Output "      $_" } }
        }
    }
}

# ---------- Stage Extra ----------
function stage_extra() {
    Write-Output "=========================================="
    Write-Output "  Stage Extra: axc test / docgen / fmt / pkg-get"
    Write-Output "=========================================="

    $extraCases = @(
        @{ Name = "axc-test-demo";      Type = "axtest";   Arg1 = "$PROJECT_DIR\tests\run\axtest_demo.ax";      Arg2 = 0;         Arg3 = "[ok]" },
        @{ Name = "axc-test-fail";      Type = "axtest";   Arg1 = "$PROJECT_DIR\tests\framework\axtest_fail_demo.ax"; Arg2 = 1;         Arg3 = "ASSERT FAILED" },
        @{ Name = "docgen-fixture";     Type = "docgen";   Arg1 = "$PROJECT_DIR\tests\docgen\fixture.ax";      Arg2 = "$PROJECT_DIR\tests\docgen\fixture.expected.md"; Arg3 = $null },
        @{ Name = "axfmt-fixture";      Type = "fmt";      Arg1 = "$PROJECT_DIR\tests\fmt\fixture.ax";         Arg2 = "$PROJECT_DIR\tests\fmt\fixture.expected.ax"; Arg3 = $null },
        @{ Name = "pkg-get (git source)";   Type = "pkgget";   Arg1 = $null; Arg2 = $null; Arg3 = $null },
        @{ Name = "pkg-put (package + index)"; Type = "pkgput"; Arg1 = $null; Arg2 = $null; Arg3 = $null }
    )

    $jobs = @()
    $caseMeta = @()

    foreach ($c in $extraCases) {
        # 节流
        Wait-ForThrottle -Jobs $jobs -Limit $ThrottleLimit

        $job = Start-Job -ScriptBlock {
            param($AxC, $name, $type, $arg1, $arg2, $arg3, $projDir)

            function norm([string]$s) { $s -replace "\r", "" -replace "`n\s*$", "" }

            switch ($type) {
                "axtest" {
                    $output = & $AxC test $arg1 2>&1
                    $rc = $LASTEXITCODE
                    $pass = ($rc -eq $arg2 -and ($output -like "*$($arg3)*"))
                    [PSCustomObject]@{
                        Name   = $name
                        Type   = $type
                        Pass   = $pass
                        Rc     = $rc
                        Output = $output
                        ExpectRc = $arg2
                        ExpectPat = $arg3
                    }
                }
                "docgen" {
                    $docOut = "$env:TEMP\ax_doc_$name.out"
                    if (Test-Path $docOut) { Remove-Item $docOut -Force }
                    & $AxC doc $arg1 >$docOut 2>$null
                    $rc = $LASTEXITCODE
                    if ($rc -ne 0) {
                        [PSCustomObject]@{ Name = $name; Type = $type; Pass = $false; Rc = $rc; Output = "axc doc rc=$rc" }
                    } else {
                        $actual = [System.IO.File]::ReadAllText($docOut, [System.Text.Encoding]::Unicode)
                        $expected = [System.IO.File]::ReadAllText($arg2, [System.Text.Encoding]::UTF8)
                        $pass = ((norm $actual) -eq (norm $expected))
                        [PSCustomObject]@{ Name = $name; Type = $type; Pass = $pass; Rc = $rc; Output = $actual }
                    }
                }
                "fmt" {
                    $fmtOut = "$env:TEMP\ax_fmt_$name.out"
                    if (Test-Path $fmtOut) { Remove-Item $fmtOut -Force }
                    & $AxC fmt $arg1 >$fmtOut 2>$null
                    $rc = $LASTEXITCODE
                    if ($rc -ne 0) {
                        [PSCustomObject]@{ Name = $name; Type = $type; Pass = $false; Rc = $rc; Output = "axc fmt rc=$rc" }
                    } else {
                        $actual = [System.IO.File]::ReadAllText($fmtOut, [System.Text.Encoding]::Unicode)
                        $expected = [System.IO.File]::ReadAllText($arg2, [System.Text.Encoding]::UTF8)
                        $pass = ((norm $actual) -eq (norm $expected))
                        [PSCustomObject]@{ Name = $name; Type = $type; Pass = $pass; Rc = $rc; Output = $actual }
                    }
                }
                "pkgget" {
                    if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
                        [PSCustomObject]@{ Name = $name; Type = $type; Pass = $false; Skip = $true; Rc = 0; Output = "git not available" }
                    } else {
                        $T = [System.IO.Path]::GetTempPath() + "axpkg_" + [Guid]::NewGuid().ToString("N")
                        $ok = $true; $detail = @()
                        try {
                            # ---- 情况 1：Git 源 ----
                            New-Item -ItemType Directory -Path "$T\librepo" -Force | Out-Null
                            New-Item -ItemType Directory -Path "$T\proj" -Force | Out-Null
                            Copy-Item "$projDir\tests\pkg\librepo\calc.ax" "$T\librepo\calc.ax"
                            Copy-Item "$projDir\tests\pkg\proj\main.ax" "$T\proj\main.ax"
                            & git init -q $T\librepo | Out-Null
                            & git -C $T\librepo add calc.ax | Out-Null
                            & git -C $T\librepo -c user.email=axc@test -c user.name=axc-test commit -qm v1 | Out-Null
                            & git -C $T\librepo tag v1.0.0 | Out-Null
                            $repo = Join-Path $T "librepo"
                            $repoJson = $repo -replace '\\', '\\'
                            $tpl = (Get-Content "$projDir\tests\pkg\proj\package.json.tpl" -Raw) -replace "@REPO@", $repoJson
                            [System.IO.File]::WriteAllText("$T\proj\package.json", $tpl)
                            Push-Location "$T\proj" | Out-Null
                            & $AxC get >$null 2>$null; $rc1 = $LASTEXITCODE
                            & $AxC check main.ax >$null 2>$null; $rc2 = $LASTEXITCODE
                            Pop-Location | Out-Null
                            $lock1 = Test-Path "$T\proj\package.lock"
                            $gitOk = ($rc1 -eq 0 -and $rc2 -eq 0 -and $lock1)
                            if (-not $gitOk) { $ok = $false; $detail += "git src rc_get=$rc1 rc_check=$rc2 lock=$lock1" }

                            # ---- 情况 2：Path 源 ----
                            New-Item -ItemType Directory -Path "$T\lib" -Force | Out-Null
                            New-Item -ItemType Directory -Path "$T\app" -Force | Out-Null
                            Copy-Item "$projDir\tests\pkg\pathdep\lib\calc.ax" "$T\lib\calc.ax"
                            Copy-Item "$projDir\tests\pkg\pathdep\app\main.ax" "$T\app\main.ax"
                            Copy-Item "$projDir\tests\pkg\pathdep\app\package.json" "$T\app\package.json"
                            Push-Location "$T\app" | Out-Null
                            & $AxC get >$null 2>$null; $rc3 = $LASTEXITCODE
                            & $AxC check main.ax >$null 2>$null; $rc4 = $LASTEXITCODE
                            Pop-Location | Out-Null
                            $lock2 = Test-Path "$T\app\package.lock"
                            $pathOk = ($rc3 -eq 0 -and $rc4 -eq 0 -and $lock2)
                            if (-not $pathOk) { $ok = $false; $detail += "path src rc_get=$rc3 rc_check=$rc4 lock=$lock2" }

                            # ---- 情况 3：Registry 源 ----
                            New-Item -ItemType Directory -Path "$T\reglib" -Force | Out-Null
                            New-Item -ItemType Directory -Path "$T\regapp" -Force | Out-Null
                            Copy-Item "$projDir\tests\pkg\registrydep\lib\calc.ax" "$T\reglib\calc.ax"
                            & tar -czf "$T\reglib\mymath-1.0.0.tar.gz" -C "$T\reglib" calc.ax
                            $sha = (Get-FileHash "$T\reglib\mymath-1.0.0.tar.gz" -Algorithm SHA256).Hash.ToLower()
                            $tarballPath = "$T\reglib\mymath-1.0.0.tar.gz".Replace('\', '/')
                            $indexPath = "$T\reglib\index.txt".Replace('\', '/')
                            $indexContent = "mymath 1.0.0 file:///$tarballPath $sha"
                            [System.IO.File]::WriteAllText("$T\reglib\index.txt", $indexContent)
                            $indexUrl = "file:///$indexPath"
                            $jsonContent = "{`n  `"deps`": {`n    `"mymath`": { `"source`": `"registry`", `"registry`": `"$indexUrl`", `"version`": `"^1.0.0`" }`n  }`n}`n"
                            [System.IO.File]::WriteAllText("$T\regapp\package.json", $jsonContent)
                            Copy-Item "$projDir\tests\pkg\registrydep\app\main.ax" "$T\regapp\main.ax"
                            Push-Location "$T\regapp" | Out-Null
                            & $AxC get >$null 2>$null; $rc5 = $LASTEXITCODE
                            & $AxC check main.ax >$null 2>$null; $rc6 = $LASTEXITCODE
                            Pop-Location | Out-Null
                            $lock3 = Test-Path "$T\regapp\package.lock"
                            $regOk = ($rc5 -eq 0 -and $rc6 -eq 0 -and $lock3)
                            if (-not $regOk) { $ok = $false; $detail += "registry src rc_get=$rc5 rc_check=$rc6 lock=$lock3" }
                        }
                        catch {
                            $ok = $false; $detail += "exception: $_"
                        }
                        finally {
                            Remove-Item $T -Recurse -Force -ErrorAction SilentlyContinue
                        }
                        [PSCustomObject]@{
                            Name   = $name
                            Type   = $type
                            Pass   = $ok
                            Rc     = 0
                            Output = ($detail -join '; ')
                        }
                    }
                }
                "pkgput" {
                    $T = [System.IO.Path]::GetTempPath() + "axpkgput_" + [Guid]::NewGuid().ToString("N")
                    New-Item -ItemType Directory -Path "$T\pkg" -Force | Out-Null
                    New-Item -ItemType Directory -Path "$T\pkg\src" -Force | Out-Null
                    Copy-Item "$projDir\tests\pkg\registrydep\lib\calc.ax" "$T\pkg\src\calc.ax"
                    $indexFile = "$T\index.txt"
                    Push-Location $T | Out-Null
                    & $AxC put "$T\pkg" mymath 1.0.0 "$indexFile"; $rc = $LASTEXITCODE
                    Pop-Location | Out-Null
                    $tarballExists = Test-Path "$T\mymath-1.0.0.tar.gz"
                    $indexExists = Test-Path $indexFile
                    $putOk = ($rc -eq 0 -and $tarballExists -and $indexExists)
                    if ($indexExists) {
                        $indexContent = [System.IO.File]::ReadAllText($indexFile, [System.Text.Encoding]::UTF8)
                        $expectedPrefix = "mymath 1.0.0 file:///"
                        $hasEntry = $indexContent -like "$expectedPrefix*"
                        if (-not $hasEntry) { $putOk = $false }
                    }
                    Remove-Item $T -Recurse -Force -ErrorAction SilentlyContinue
                    [PSCustomObject]@{
                        Name   = $name
                        Type   = $type
                        Pass   = $putOk
                        Rc     = $rc
                        Output = "rc=$rc tarball=$tarballExists index=$indexExists"
                    }
                }
                default {
                    [PSCustomObject]@{ Name = $name; Type = $type; Pass = $false; Rc = 0; Output = "unknown type $type" }
                }
            }
        } -ArgumentList $AxC, $c.Name, $c.Type, $c.Arg1, $c.Arg2, $c.Arg3, $PROJECT_DIR

        $jobs += $job
        $caseMeta += [PSCustomObject]@{ Job = $job; Name = $c.Name; Type = $c.Type }
    }

    # Wait for all parallel jobs to finish
    Wait-ForAllJobs -Jobs $jobs

    # Collect results in the main thread (ok/fail counters live here)
    foreach ($meta in $caseMeta) {
        $name = $meta.Name
        $result = Receive-Job $meta.Job
        Remove-Job $meta.Job -Force

        $script:TOTAL++
        if ($result.Skip) {
            skip_ "$name ($($result.Output))"
        }
        elseif ($result.Pass) {
            ok $name
        } else {
            if ($meta.Type -eq "axtest") {
                fail "$name (axc test rc=$($result.Rc), expected $($result.ExpectRc); output missing '$($result.ExpectPat)')"
                $result.Output | ForEach-Object { Write-Output "      $_" }
            }
            elseif ($meta.Type -eq "docgen") {
                fail "$name (docgen output mismatch with baseline)"
                $result.Output | ForEach-Object { Write-Output "      $_" }
            }
            elseif ($meta.Type -eq "fmt") {
                fail "$name (fmt output mismatch with baseline)"
                $result.Output | ForEach-Object { Write-Output "      $_" }
            }
            elseif ($meta.Type -eq "pkgget") {
                fail "$name (pkg-get failed: $($result.Output))"
            }
            elseif ($meta.Type -eq "pkgput") {
                fail "$name (pkg-put failed: $($result.Output))"
            }
            else {
                fail "$name (failed)"
            }
        }
    }
}

# ---------- Main ----------
Write-Output "=========================================="
Write-Output "  axlang staged regression test"
Write-Output "=========================================="
Write-Output "Compiler: $AxC"
Write-Output "Mode:     $(if ($Quick) { 'quick (skip Leak/Socket)' } else { 'full (include Leak/Socket)' })"
if ($Stage) { Write-Output "Stage:    $Stage (this stage only)" }
if ($Timing) { Write-Output "Timing:   enabled (--timing passed to axc run)" }
Write-Output ""

# Warm-up: precompile axc runtime + stdlib once so axc run reuses .o cache
if (-not $SkipPrecompile) {
    Write-Output "=========================================="
    Write-Output "  Precompiling axc runtime & stdlib (compile-core)"
    Write-Output "=========================================="
    & $AxC compile-core
    $precompileRc = $LASTEXITCODE
    if ($precompileRc -ne 0) {
        Write-Error "axc compile-core failed with rc=$precompileRc"; exit $precompileRc
    }
    Write-Output ""
}

switch ($Stage) {
    "" {
        stage_run
        stage_neg
        stage_mod
        stage_extra
        if ($Quick) {
            Write-Output ""
            Write-Output "=== Note: leak scan (Stage Leak) and socket test skipped (quick mode) ==="
            Write-Output "   Full run incl. leak scan: .\tests\run_all_tests.ps1 --Full"
            Write-Output "   Leak scan only:           .\tests\run_all_tests.ps1 --Stage Leak"
        } else {
            stage_leak
        }
    }
    "Run"   { stage_run }
    "Leak"  { stage_leak }
    "Neg"   { stage_neg }
    "Mod"   { stage_mod }
    "Extra" { stage_extra }
    default { Write-Error "Unknown stage: $Stage"; exit 2 }
}

Write-Output ""
Write-Output "=========================================="
Write-Output "  Result: $script:PASS / $script:TOTAL passed (skipped $script:SKIP)"
if ($script:FAIL -eq 0) { Write-Output "  All passed" }
else { Write-Output "  $script:FAIL failures" }
Write-Output "=========================================="
exit $script:FAIL
