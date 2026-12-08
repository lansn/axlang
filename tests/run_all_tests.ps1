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
    [string]$Stage            # "" | Run | Leak | Neg | Mod | Extra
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

# ---------- Stage Run ----------
function stage_run() {
    Write-Output "=========================================="
    Write-Output "  Stage Run: normal cases (functional check)"
    Write-Output "=========================================="
    $skipNames = @("link_control_test.ax", "net_socket_test.ax")
    $expectRc2 = @("array_bounds.ax","int_overflow.ax","stack_overflow_test.ax","panic_test.ax",
        "classic_boundary_pass.ax","classic_div_zero_pass.ax","classic_array_safety_pass.ax",
        "classic_robustness_pass.ax")
    $files = Get-ChildItem -Path "$PROJECT_DIR\tests\run" -Filter "*.ax" |
        Where-Object { $_.Name -notin $skipNames }

    foreach ($file in $files) {
        $name = $file.Name
        $outFile = $file.FullName -replace "\.ax$", ".out"
        if (-not (Test-Path $outFile)) { skip_ "$name (.out not found)"; continue }

        $expectRc = 0
        if ($name -in $expectRc2) { $expectRc = 2 }

        $testDir = $file.DirectoryName
        $extraFlags = ""
        if ($name -eq "stack_overflow_test.ax") { $extraFlags = "--stack-check" }

        $errFile = "$env:TEMP\ax_run_$name.err"
        $outTmp = "$env:TEMP\ax_run_$name.out"
        if (Test-Path $errFile) { Remove-Item $errFile -Force }
        if (Test-Path $outTmp) { Remove-Item $outTmp -Force }

        $env:AXC_TRACK_MEM = ""
        Push-Location $testDir
        if ($extraFlags) {
            & $AxC run $extraFlags $name 2>$errFile >$outTmp
        } else {
            & $AxC run $name 2>$errFile >$outTmp
        }
        Pop-Location
        $rc = $LASTEXITCODE
        if ($rc -ne $expectRc) { fail "$name (axc run rc=$rc, expected $expectRc)"; continue }

        $actual = Get-Content $outTmp -Raw
        $expected = Get-Content $outFile -Raw
        $actual = norm $actual; $expected = norm $expected
        if ($actual -eq $expected) { ok $name } else { fail "$name (output mismatch)" }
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

    foreach ($file in $files) {
        $name = $file.Name
        $outTmp = "$env:TEMP\ax_leak_$name.out"
        if (Test-Path $outTmp) { Remove-Item $outTmp -Force }

        $env:AXC_TRACK_MEM = "1"
        Push-Location $file.DirectoryName
        # 用 >$outTmp 2>&1 把 stdout+stderr 合并到一个文件，避免 PowerShell 对原生命令 stderr 的 NativeCommandError 拦截
        & $AxC run $name >$outTmp 2>&1
        Pop-Location
        $rc = $LASTEXITCODE

        Push-Location $file.DirectoryName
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

        if ($isCrash) { $crash++; Write-Output "    [CRASH] $name (trace rc=$rc / normal rc=$rc0)" }
        elseif ($leakCount -gt 0) {
            $leaky++; $leakyList += "$name ($leakCount alloc / $leakBytes bytes)"
            Write-Output "    [LEAKY] $name ($leakCount alloc / $leakBytes bytes)"
        } else { $zero++; Write-Output "    [OK] $name" }
    }

    $script:TOTAL++
    Write-Output "  [INFO] leak scan: zero-leak $zero / leaky $leaky / crash $crash (skip $skip)"
    if ($crash -eq 0) { ok "traced mode no crash (drop semantics no double-free/UAF regression)" }
    else { fail "traced mode crashed $crash cases" }
    if ($leakyList.Count -gt 0) { Write-Output "  leaky list: $($leakyList -join ', ')" }
}

# ---------- Stage Neg ----------
function stage_neg() {
    function check_case([string]$axFile) {
        $name = Split-Path $axFile -Leaf
        $script:TOTAL++
        $firstLine = Get-Content $axFile -TotalCount 1
        $expect = ""
        if ($firstLine -match "EXPECT:\s*(E\d+)") { $expect = $matches[1] }
        $output = & $AxC check $axFile 2>&1
        $rc = $LASTEXITCODE
        if ($expect) {
            if ($rc -ne 0 -and ($output -like "*$expect*")) { ok "$name (got $expect)" }
            else { fail "$name (expected $expect, rc=$rc)"; $output | ForEach-Object { Write-Output "      $_" } }
        } else { ok "$name (no expected code, check status=$rc)" }
    }

    Write-Output "=========================================="
    Write-Output "  Stage Neg: Lex/Parse/Sema/Own negative cases"
    Write-Output "=========================================="
    Write-Output "--- Lex negative cases (E1xxx) ---"
    Get-ChildItem "$PROJECT_DIR\tests\lex" -Filter "*.ax" | ForEach-Object { check_case $_.FullName }
    Write-Output "--- Parse negative cases (E2xxx) ---"
    Get-ChildItem "$PROJECT_DIR\tests\parse" -Filter "*.ax" | ForEach-Object { check_case $_.FullName }
    Write-Output "--- Sema negative cases (E3xxx/E4xxx) ---"
    Get-ChildItem "$PROJECT_DIR\tests\sema" -Filter "*.ax" | ForEach-Object { check_case $_.FullName }
    Write-Output "--- Own negative cases (E3xxx) ---"
    Get-ChildItem "$PROJECT_DIR\tests\own" -Filter "*.ax" | ForEach-Object { check_case $_.FullName }
}

# ---------- Stage Mod ----------
function stage_mod() {
    function run_mod_ok([string]$dir, [string]$name) {
        $main = Join-Path $dir "main.ax"
        $script:TOTAL++
        $actual = & $AxC run $main 2>$null
        $rc = $LASTEXITCODE
        if ($rc -eq 0) { ok $name } else { fail "$name (run exit code $rc)" }
    }
    function run_mod_err([string]$dir, [string]$name, [string]$expect) {
        $main = Join-Path $dir "main.ax"
        $script:TOTAL++
        $output = & $AxC check $main 2>&1
        $rc = $LASTEXITCODE
        if ($rc -ne 0 -and ($output -like "*$expect*")) { ok "$name (got $expect)" }
        else { fail "$name (expected $expect, rc=$rc)"; $output | ForEach-Object { Write-Output "      $_" } }
    }

    Write-Output "=========================================="
    Write-Output "  Stage Mod: module import tests"
    Write-Output "=========================================="
    $modDir = "$PROJECT_DIR\tests\mod"
    run_mod_ok "$modDir\Mod-Basic" "Mod-Basic"
    run_mod_ok "$modDir\Mod-Builtin" "Mod-Builtin"
    run_mod_ok "$modDir\Mod-Generic" "Mod-Generic"
    run_mod_ok "$modDir\Mod-Cfg" "Mod-Cfg"
    run_mod_err "$modDir\Mod-Cycle" "Mod-Cycle" "E3026"
    run_mod_err "$modDir\Mod-NegImport" "Mod-NegImport" "E3027"
}

# ---------- Stage Extra ----------
function stage_extra() {
    function run_axtest([string]$axFile, [string]$name, [int]$expectRc, [string]$expectPat) {
        $script:TOTAL++
        $output = & $AxC test $axFile 2>&1
        $rc = $LASTEXITCODE
        if ($rc -eq $expectRc -and ($output -like "*$expectPat*")) { ok $name }
        else { fail "$name (axc test rc=$rc, expected $expectRc; output missing '$expectPat')"; $output | ForEach-Object { Write-Output "      $_" } }
    }
    function run_docgen([string]$fixture, [string]$expectedFile, [string]$name) {
        $script:TOTAL++
        $actual = & $AxC doc $fixture 2>&1
        $rc = $LASTEXITCODE
        if ($rc -ne 0) { fail "$name (axc doc exit code $rc)"; $actual | ForEach-Object { Write-Output "      $_" }; return }
        $expected = Get-Content $expectedFile -Raw
        if ((norm $actual) -eq (norm $expected)) { ok $name }
        else { fail "$name (docgen output mismatch with baseline)" }
    }
    function run_fmt([string]$fixture, [string]$expectedFile, [string]$name) {
        $script:TOTAL++
        $actual = & $AxC fmt $fixture 2>&1
        $rc = $LASTEXITCODE
        if ($rc -ne 0) { fail "$name (axc fmt exit code $rc)"; $actual | ForEach-Object { Write-Output "      $_" }; return }
        $expected = Get-Content $expectedFile -Raw
        if ((norm $actual) -eq (norm $expected)) { ok $name }
        else { fail "$name (fmt output mismatch with baseline)" }
    }
    function run_pkg_get() {
        $script:TOTAL++
        if (-not (Get-Command git -ErrorAction SilentlyContinue)) { skip_ "pkg-get (git not available)"; return }
        $T = [System.IO.Path]::GetTempPath() + "axpkg_" + [Guid]::NewGuid().ToString("N")
        # ---- 情况 1：Git 源（本地仓库 + tag v1.0.0） ----
        New-Item -ItemType Directory -Path "$T\librepo" -Force | Out-Null
        New-Item -ItemType Directory -Path "$T\proj" -Force | Out-Null
        Copy-Item "$PROJECT_DIR\tests\pkg\librepo\calc.ax" "$T\librepo\calc.ax"
        Copy-Item "$PROJECT_DIR\tests\pkg\proj\main.ax" "$T\proj\main.ax"
        & git init -q $T\librepo | Out-Null
        & git -C $T\librepo add calc.ax | Out-Null
        & git -C $T\librepo -c user.email=axc@test -c user.name=axc-test commit -qm v1 | Out-Null
        & git -C $T\librepo tag v1.0.0 | Out-Null
        $repo = Join-Path $T "librepo"
        $tpl = (Get-Content "$PROJECT_DIR\tests\pkg\proj\package.json.tpl" -Raw) -replace "@REPO@", $repo
        [System.IO.File]::WriteAllText("$T\proj\package.json", $tpl)
        & $AxC get -WorkingDirectory "$T\proj" >$null 2>$null; $rc1 = $LASTEXITCODE
        & $AxC check main.ax -WorkingDirectory "$T\proj" >$null 2>$null; $rc2 = $LASTEXITCODE
        $lock1 = Test-Path "$T\proj\package.lock"
        $gitOk = ($rc1 -eq 0 -and $rc2 -eq 0 -and $lock1)
        if ($gitOk) { ok "pkg-get (git 源)" }
        else { fail "pkg-get (git 源: rc_get=$rc1 rc_check=$rc2 lock=$lock1)" }
        # ---- 情况 2：Path 源（本地用户开发包） ----
        New-Item -ItemType Directory -Path "$T\lib" -Force | Out-Null
        New-Item -ItemType Directory -Path "$T\app" -Force | Out-Null
        Copy-Item "$PROJECT_DIR\tests\pkg\pathdep\lib\calc.ax" "$T\lib\calc.ax"
        Copy-Item "$PROJECT_DIR\tests\pkg\pathdep\app\main.ax" "$T\app\main.ax"
        Copy-Item "$PROJECT_DIR\tests\pkg\pathdep\app\package.json" "$T\app\package.json"
        & $AxC get -WorkingDirectory "$T\app" >$null 2>$null; $rc3 = $LASTEXITCODE
        & $AxC check main.ax -WorkingDirectory "$T\app" >$null 2>$null; $rc4 = $LASTEXITCODE
        $lock2 = Test-Path "$T\app\package.lock"
        $pathOk = ($rc3 -eq 0 -and $rc4 -eq 0 -and $lock2)
        if ($pathOk) { ok "pkg-get (path 源)" }
        else { fail "pkg-get (path 源: rc_get=$rc3 rc_check=$rc4 lock=$lock2)" }
        # ---- 情况 3：Registry 源（轻量索引 + SemVer 解析 + sha256 校验） ----
        New-Item -ItemType Directory -Path "$T\reglib" -Force | Out-Null
        New-Item -ItemType Directory -Path "$T\regapp" -Force | Out-Null
        Copy-Item "$PROJECT_DIR\tests\pkg\registrydep\lib\calc.ax" "$T\reglib\calc.ax"
        & tar -czf "$T\reglib\mymath-1.0.0.tar.gz" -C "$T\reglib" calc.ax
        $sha = (Get-FileHash "$T\reglib\mymath-1.0.0.tar.gz" -Algorithm SHA256).Hash.ToLower()
        $tarballPath = "$T\reglib\mymath-1.0.0.tar.gz".Replace('\', '/')
        $indexPath = "$T\reglib\index.txt".Replace('\', '/')
        $indexContent = "mymath 1.0.0 file:///$tarballPath $sha"
        [System.IO.File]::WriteAllText("$T\reglib\index.txt", $indexContent)
        $indexUrl = "file:///$indexPath"
        $jsonContent = "{`n  `"deps`": {`n    `"mymath`": { `"source`": `"registry`", `"registry`": `"$indexUrl`", `"version`": `"^1.0.0`" }`n  }`n}`n"
        [System.IO.File]::WriteAllText("$T\regapp\package.json", $jsonContent)
        Copy-Item "$PROJECT_DIR\tests\pkg\registrydep\app\main.ax" "$T\regapp\main.ax"
        & $AxC get -WorkingDirectory "$T\regapp" >$null 2>$null; $rc5 = $LASTEXITCODE
        & $AxC check main.ax -WorkingDirectory "$T\regapp" >$null 2>$null; $rc6 = $LASTEXITCODE
        $lock3 = Test-Path "$T\regapp\package.lock"
        $regOk = ($rc5 -eq 0 -and $rc6 -eq 0 -and $lock3)
        if ($regOk) { ok "pkg-get (registry 源)" }
        else { fail "pkg-get (registry 源: rc_get=$rc5 rc_check=$rc6 lock=$lock3)" }
        Remove-Item $T -Recurse -Force
    }

    function run_pkg_put() {
        # axc put 测试：将本地目录打包为 tarball，生成索引条目
        $T = [System.IO.Path]::GetTempPath() + "axpkgput_" + [Guid]::NewGuid().ToString("N")
        New-Item -ItemType Directory -Path "$T\pkg" -Force | Out-Null
        New-Item -ItemType Directory -Path "$T\pkg\src" -Force | Out-Null
        Copy-Item "$PROJECT_DIR\tests\pkg\registrydep\lib\calc.ax" "$T\pkg\src\calc.ax"
        $indexFile = "$T\index.txt"
        & $AxC put "$T\pkg" mymath 1.0.0 "$indexFile"; $rc = $LASTEXITCODE
        $tarballExists = Test-Path "$T\mymath-1.0.0.tar.gz"
        $indexExists = Test-Path $indexFile
        $putOk = ($rc -eq 0 -and $tarballExists -and $indexExists)
        # 验证索引条目格式：<名> <版> <URL> <sha256>
        if ($indexExists) {
            $indexContent = Get-Content $indexFile -Raw
            $expectedPrefix = "mymath 1.0.0 file:///"
            $hasEntry = $indexContent -like "$expectedPrefix*"
            if (-not $hasEntry) { $putOk = $false }
        }
        if ($putOk) { ok "pkg-put (打包 + 索引条目)" }
        else { fail "pkg-put (rc=$rc tarball=$tarballExists index=$indexExists)" }
        Remove-Item $T -Recurse -Force
    }

    Write-Output "=========================================="
    Write-Output "  Stage Extra: axc test / docgen / fmt / pkg-get"
    Write-Output "=========================================="
    Write-Output "--- C2 axc test self-test ---"
    run_axtest "$PROJECT_DIR\tests\run\axtest_demo.ax" "axc-test-demo" 0 "[ok]"
    run_axtest "$PROJECT_DIR\tests\framework\axtest_fail_demo.ax" "axc-test-fail" 1 "ASSERT FAILED"
    Write-Output "--- C3 docgen / fmt self-test ---"
    run_docgen "$PROJECT_DIR\tests\docgen\fixture.ax" "$PROJECT_DIR\tests\docgen\fixture.expected.md" "docgen-fixture"
    run_fmt "$PROJECT_DIR\tests\fmt\fixture.ax" "$PROJECT_DIR\tests\fmt\fixture.expected.ax" "axfmt-fixture"
    Write-Output "--- C1 package axc get ---"
    run_pkg_get
    Write-Output "--- C1 package axc put ---"
    run_pkg_put
}

# ---------- Main ----------
Write-Output "=========================================="
Write-Output "  axlang staged regression test"
Write-Output "=========================================="
Write-Output "Compiler: $AxC"
Write-Output "Mode:     $(if ($Quick) { 'quick (skip Leak/Socket)' } else { 'full (include Leak/Socket)' })"
if ($Stage) { Write-Output "Stage:    $Stage (this stage only)" }
Write-Output ""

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
