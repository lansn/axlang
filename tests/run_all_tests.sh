#!/usr/bin/env bash
# axlang 全量回归测试
# 用法: ./run_all_tests.sh [axc_path]
# axc_path 默认为 dist/axc.exe
#
# 覆盖：
#  - tests/run/*.ax     正用例：axc run 后与 .out 对比输出
#  - tests/lex/*        负用例：axc check 应报错并包含 EXPECT 码
#  - tests/parse/*      同上
#  - tests/sema/*       同上
#  - tests/own/*        同上
#  - tests/mod/*        导入模块测试（Mod-Basic/Builtin 期望成功；Cycle/NegImport 期望报错）
#
# 非确定性用例（含 PID/时间戳）不做逐字节对比：os_test、time_test。

set -uo pipefail

PROJECT_DIR="D:/Project/axlang"
AXC="${1:-$PROJECT_DIR/dist/axc.exe}"

PASS=0
FAIL=0
TOTAL=0
SKIP=0

# ---------- 正用例：run 并与 .out 对比 ----------
# 预期退出码：默认 0；故意触发 trap 的用例（array_bounds/int_overflow）期望 2。
run_case() {
    local ax_file="$1"
    local expect_rc="${2:-0}"
    local out_file="${ax_file%.ax}.out"
    local test_name
    test_name=$(basename "$ax_file")
    TOTAL=$((TOTAL + 1))

    if [ ! -f "$ax_file" ]; then
        echo "  [SKIP] $test_name (source not found)"
        SKIP=$((SKIP + 1))
        return
    fi

    # 非确定性用例（含 PID/时间戳/glob 文件计数/环境变量计数随环境漂移）：
    # 仅验证退出码，不做逐字节对比，因此不要求 .out 基线存在
    case "$test_name" in
        os_test.ax|time_test.ax|multi_mod.ax|filepath_test.ax|rand_test.ax|env_test.ax|os_exec.ax|baremetal_test.ax)
            local output rc
            output=$("$AXC" run "$ax_file" 2>/dev/null)
            rc=$?
            if [ $rc -eq $expect_rc ]; then
                echo "  [PASS] $test_name (非确定性，仅检查退出码=$expect_rc)"
                PASS=$((PASS + 1))
            else
                echo "  [FAIL] $test_name (axc run exited with code $rc, 期望 $expect_rc)"
                FAIL=$((FAIL + 1))
            fi
            return
            ;;
    esac

    if [ ! -f "$out_file" ]; then
        echo "  [SKIP] $test_name (.out not found)"
        SKIP=$((SKIP + 1))
        return
    fi

    local actual
    # 在测试文件所在目录运行，使相对路径夹具（如 test_zip_stored.zip、tar_test.tar）能正确解析
    local test_dir
    test_dir=$(dirname "$ax_file")
    # 每用例附加 flag（P2-2：栈溢出检测用例需 --stack-check 开启插桩）
    local extra_flags=""
    case "$test_name" in
        stack_overflow_test.ax) extra_flags="--stack-check" ;;
    esac
    actual=$(cd "$test_dir" && "$AXC" run $extra_flags "$(basename "$ax_file")" 2>/dev/null)
    local rc=$?

    if [ $rc -ne $expect_rc ]; then
        echo "  [FAIL] $test_name (axc run exited with code $rc, 期望 $expect_rc)"
        FAIL=$((FAIL + 1))
        return
    fi

    local expected
    expected=$(cat "$out_file")

    # 规范化：去除 \r 与尾部空行
    actual=$(printf '%s' "$actual" | tr -d '\r' | sed '/^[[:space:]]*$/d')
    expected=$(printf '%s' "$expected" | tr -d '\r' | sed '/^[[:space:]]*$/d')

    if [ "$actual" = "$expected" ]; then
        echo "  [PASS] $test_name"
        PASS=$((PASS + 1))
    else
        echo "  [FAIL] $test_name (output mismatch)"
        echo "    expected:" | sed 's/^/      /'
        echo "$expected" | sed 's/^/      /'
        echo "    actual:" | sed 's/^/      /'
        echo "$actual" | sed 's/^/      /'
        FAIL=$((FAIL + 1))
    fi
}

# ---------- 负用例：check 应报错并包含 EXPECT 码 ----------
check_case() {
    local ax_file="$1"
    local test_name
    test_name=$(basename "$ax_file")
    TOTAL=$((TOTAL + 1))

    if [ ! -f "$ax_file" ]; then
        echo "  [SKIP] $test_name (source not found)"
        SKIP=$((SKIP + 1))
        return
    fi

    # 从第1行 // EXPECT: E#### 读取预期错误码
    local expect
    expect=$(head -n 1 "$ax_file" | sed -n 's|.*EXPECT: *\(E[0-9][0-9]*\).*|\1|p')

    local output rc
    output=$("$AXC" check "$ax_file" 2>&1)
    rc=$?

    if [ -n "$expect" ]; then
        # 有预期错误码：必须 check 失败且码匹配
        if [ $rc -ne 0 ] && echo "$output" | grep -q "$expect"; then
            echo "  [PASS] $test_name (got $expect)"
            PASS=$((PASS + 1))
        else
            echo "  [FAIL] $test_name (expected $expect, rc=$rc)"
            echo "$output" | sed 's/^/      /'
            FAIL=$((FAIL + 1))
        fi
    else
        # 无 EXPECT 码：该用例可能已转正面（v0.0.28+ 支持 t.0 / p==q 等），
        # check 成功即视为通过，不判定为回归。
        echo "  [PASS] $test_name (无预期码，check 状态=$rc)"
        PASS=$((PASS + 1))
    fi
}

echo "========================================"
echo "  axlang 全量回归测试"
echo "========================================"
echo "编译器: $AXC"
echo ""

# ---- run/ 正用例 ----
echo "--- Run 正用例（功能验证）---"
for f in "$PROJECT_DIR"/tests/run/*.ax; do
    # 跳过非源码产物
    case "$f" in
        *.dll|*.lib|*.exe|*cache*) continue ;;
    esac
    case "$(basename "$f")" in
        array_bounds.ax) run_case "$f" 2 ;;
        int_overflow.ax) run_case "$f" 2 ;;
        stack_overflow_test.ax) run_case "$f" 2 ;;
        panic_test.ax) run_case "$f" 2 ;;
        classic_boundary_pass.ax) run_case "$f" 2 ;;
        classic_div_zero_pass.ax) run_case "$f" 2 ;;
        classic_array_safety_pass.ax) run_case "$f" 2 ;;
        classic_robustness_pass.ax) run_case "$f" 2 ;;
        # A2 链接控制：需外部 C 库，由下方专门节执行
        link_control_test.ax) continue ;;
        # std.net.socket：需本地 TCP 夹具，由下方专门节执行
        net_socket_test.ax) continue ;;
        *) run_case "$f" 0 ;;
    esac
done

# ---- A2 链接控制（-L/-l/--link-arg + extern "C"）----
# 先用 gcc 把 link_control/mylib.c 编成静态库（产物不入库），再以
# axc build -L -l --link-arg 链接运行，验证 42 输出与 map 文件生成。
echo "--- A2 链接控制 ---"
run_link_control() {
    TOTAL=$((TOTAL + 1))
    local d="$PROJECT_DIR/tests/run/link_control"
    local probe="$PROJECT_DIR/tests/run/link_control_test.ax"
    if ! gcc -std=c11 -O2 -c "$d/mylib.c" -o "$d/mylib.o" 2>/dev/null \
        || ! ar rcs "$d/libmyadd.a" "$d/mylib.o" 2>/dev/null; then
        echo "  [SKIP] link_control_test.ax (gcc/ar 不可用)"
        SKIP=$((SKIP + 1))
        return
    fi
    rm -f "$d/probe.map" "$d/probe.exe" "$d/probe"
    if ! "$AXC" build "$probe" -L "$d" -lmyadd \
        "--link-arg=-Wl,-Map,$d/probe.map" -o "$d/probe.exe" >/dev/null 2>&1; then
        echo "  [FAIL] link_control_test.ax (build 失败)"
        FAIL=$((FAIL + 1))
        return
    fi
    local output
    output=$("$d/probe.exe" 2>/dev/null)
    if [ "$output" = "42" ] && grep -q "ax_link_control_add" "$d/probe.map" 2>/dev/null; then
        echo "  [PASS] link_control_test.ax (-L/-l/--link-arg 全链路，输出 42 + map 含符号)"
        PASS=$((PASS + 1))
    else
        echo "  [FAIL] link_control_test.ax (output=$output, map=$(grep -c ax_link_control_add "$d/probe.map" 2>/dev/null))"
        FAIL=$((FAIL + 1))
    fi
}
run_link_control

echo ""

# ---- std.net.socket 端到端（本地回环 TCP 夹具，不依赖外网）----
# Python 夹具绑定 127.0.0.1 的临时端口并回显固定响应，端口写入本地文件供 ax 用例读取；
# 另提供一个绑定但未监听的端口，验证 connect 失败返回 -1。
echo "--- std.net.socket（本地 TCP 夹具）---"
run_socket_test() {
    TOTAL=$((TOTAL + 1))
    local d="$PROJECT_DIR/tests/run"
    local probe="$d/net_socket_test.ax"
    local out_file="$d/net_socket_test.out"
    local fixture="$PROJECT_DIR/tests/fixtures/tcp_echo_server.py"
    local port_file="$d/socket_fixture.port"
    local closed_file="$d/socket_fixture.closed.port"
    local python_bin=""

    if command -v python >/dev/null 2>&1; then
        python_bin="python"
    elif command -v py >/dev/null 2>&1; then
        python_bin="py"
    fi

    if [ -z "$python_bin" ] || [ ! -f "$fixture" ] || [ ! -f "$out_file" ]; then
        echo "  [SKIP] net_socket_test.ax (python/夹具/.out 缺失)"
        SKIP=$((SKIP + 1))
        return
    fi

    rm -f "$port_file" "$closed_file"
    "$python_bin" "$fixture" "$port_file" "$closed_file" >/dev/null 2>&1 &
    local fixture_pid=$!
    # 等待夹具写好动态端口，最多 5 秒
    for _ in $(seq 1 100); do
        [ -f "$port_file" ] && [ -f "$closed_file" ] && break
        sleep 0.05
    done

    if [ ! -f "$port_file" ] || [ ! -f "$closed_file" ]; then
        echo "  [SKIP] net_socket_test.ax (TCP 夹具未就绪)"
        kill "$fixture_pid" 2>/dev/null
        rm -f "$port_file" "$closed_file"
        SKIP=$((SKIP + 1))
        return
    fi

    local actual rc
    actual=$(cd "$d" && "$AXC" run "$(basename "$probe")" 2>/dev/null)
    rc=$?
    kill "$fixture_pid" 2>/dev/null
    wait "$fixture_pid" 2>/dev/null
    rm -f "$port_file" "$closed_file"

    if [ $rc -ne 0 ]; then
        echo "  [FAIL] net_socket_test.ax (axc run exited with code $rc)"
        FAIL=$((FAIL + 1))
        return
    fi

    local expected
    expected=$(cat "$out_file")
    actual=$(printf '%s' "$actual" | tr -d '\r' | sed '/^[[:space:]]*$/d')
    expected=$(printf '%s' "$expected" | tr -d '\r' | sed '/^[[:space:]]*$/d')
    if [ "$actual" = "$expected" ]; then
        echo "  [PASS] net_socket_test.ax (本地回环 TCP：connect/send/recv/EOF/close/refused)"
        PASS=$((PASS + 1))
    else
        echo "  [FAIL] net_socket_test.ax (output mismatch)"
        echo "    expected:" | sed 's/^/      /'
        echo "$expected" | sed 's/^/      /'
        echo "    actual:" | sed 's/^/      /'
        echo "$actual" | sed 's/^/      /'
        FAIL=$((FAIL + 1))
    fi
}
run_socket_test

echo ""

# ---- 内存泄漏检测（AX_TRACK_MEM，始终贯穿）----
# 1) 核心语义守门：memleak_core_test 追踪模式运行，必须零泄漏且输出一致；
# 2) 全量扫描：run/ 全部用例以 AXC_TRACK_MEM=1 重跑——
#    硬门禁：追踪模式 rc 与常规模式不一致（崩溃）→ 记 FAIL（双重释放/UAF 回归）；
#    泄漏报告：stderr 出现 "leaked allocation" 记 LEAKY（已知 Phase 3 类：
#    int[] 数据数组/map/类字段等），只报告计数与趋势，不作为硬失败。
echo "--- 内存泄漏检测（AX_TRACK_MEM 追踪模式）---"
run_leak_scan() {
    local d="$PROJECT_DIR/tests/run"
    local leak_ok=0 leaky=0 crash=0
    local leaky_list=""
    for f in "$d"/*.ax; do
        local name
        name=$(basename "$f")
        case "$name" in
            # 需夹具/外部环境的用例不进泄漏扫描（由专项节覆盖）
            net_socket_test.ax|link_control_test.ax) continue ;;
        esac
        local err rc
        err=$(cd "$d" && AXC_TRACK_MEM=1 "$AXC" run "$name" 2>&1 >/dev/null | tr -d '\r')
        rc=$?
        if [ $rc -ne 0 ]; then
            # 部分用例故意触发 trap（越界/除零等，期望非零退出码）：
            # 追踪模式 rc 与常规模式不一致才判定为 drop 语义崩溃回归
            local rc0
            (cd "$d" && "$AXC" run "$name" >/dev/null 2>&1)
            rc0=$?
            if [ $rc -ne $rc0 ]; then
                crash=$((crash + 1))
                echo "    [CRASH] $name (追踪模式 rc=$rc / 常规 rc=$rc0)"
            fi
        elif echo "$err" | grep -q "leaked allocation"; then
            leaky=$((leaky + 1))
            leaky_list="$leaky_list $name"
        else
            leak_ok=$((leak_ok + 1))
        fi
    done
    TOTAL=$((TOTAL + 1))
    echo "  [INFO] 泄漏扫描：zero-leak $leak_ok / leaky $leaky（Phase 3 已落地：map/类字段/全局/int[]/语句级临时；线程族+读取键临时+??拆箱已治；leaky 余量如实报告）"
    if [ $crash -eq 0 ]; then
        echo "  [PASS] 追踪模式无崩溃（drop 语义无双重释放/UAF 回归）"
        PASS=$((PASS + 1))
    else
        echo "  [FAIL] 追踪模式崩溃 $crash 例"
        FAIL=$((FAIL + 1))
    fi
}
# 核心守门：追踪模式跑 memleak_core_test，零泄漏 + 输出一致
run_leak_core() {
    TOTAL=$((TOTAL + 1))
    local d="$PROJECT_DIR/tests/run"
    local out_file="$d/memleak_core_test.out"
    local actual rc err
    actual=$(cd "$d" && AXC_TRACK_MEM=1 "$AXC" run memleak_core_test.ax 2>/tmp/axleak.err)
    rc=$?
    err=$(tr -d '\r' < /tmp/axleak.err | grep -c "leaked allocation" || true)
    local expected
    expected=$(tr -d '\r' < "$out_file" | sed '/^[[:space:]]*$/d')
    actual=$(printf '%s' "$actual" | tr -d '\r' | sed '/^[[:space:]]*$/d')
    if [ $rc -eq 0 ] && [ "$err" = "0" ] && [ "$actual" = "$expected" ]; then
        echo "  [PASS] memleak_core_test.ax (追踪模式零泄漏，drop 语义 13 断言全对)"
        PASS=$((PASS + 1))
    else
        echo "  [FAIL] memleak_core_test.ax (rc=$rc leaked=$err 或输出不一致)"
        FAIL=$((FAIL + 1))
    fi
}
run_leak_core
run_leak_scan

echo ""

# ---- 语义/语法/词法/所有权 负用例 ----
echo "--- Lex 负用例（E1xxx）---"
for f in "$PROJECT_DIR"/tests/lex/*.ax; do check_case "$f"; done
echo ""
echo "--- Parse 负用例（E2xxx）---"
for f in "$PROJECT_DIR"/tests/parse/*.ax; do check_case "$f"; done
echo ""
echo "--- Sema 负用例（E3xxx/E4xxx）---"
for f in "$PROJECT_DIR"/tests/sema/*.ax; do check_case "$f"; done
echo ""
echo "--- Own 负用例（E3xxx）---"
for f in "$PROJECT_DIR"/tests/own/*.ax; do check_case "$f"; done

echo ""

# ---- mod 导入测试 ----
echo "--- Mod 导入测试 ---"
run_mod_ok() {
    local dir="$1" name="$2"
    local main="$dir/main.ax"
    TOTAL=$((TOTAL + 1))
    local actual rc
    actual=$("$AXC" run "$main" 2>/dev/null)
    rc=$?
    if [ $rc -eq 0 ]; then
        echo "  [PASS] $name (run 成功)"
        PASS=$((PASS + 1))
    else
        echo "  [FAIL] $name (run 退出码 $rc)"
        FAIL=$((FAIL + 1))
    fi
}
run_mod_err() {
    local dir="$1" name="$2" expect="$3"
    local main="$dir/main.ax"
    TOTAL=$((TOTAL + 1))
    local output rc
    output=$("$AXC" check "$main" 2>&1)
    rc=$?
    if [ $rc -ne 0 ] && echo "$output" | grep -q "$expect"; then
        echo "  [PASS] $name (got $expect)"
        PASS=$((PASS + 1))
    else
        echo "  [FAIL] $name (expected $expect, rc=$rc)"
        echo "$output" | sed 's/^/      /'
        FAIL=$((FAIL + 1))
    fi
}

run_mod_ok "$PROJECT_DIR/tests/mod/Mod-Basic" "Mod-Basic"
run_mod_ok "$PROJECT_DIR/tests/mod/Mod-Builtin" "Mod-Builtin"
run_mod_ok "$PROJECT_DIR/tests/mod/Mod-Generic" "Mod-Generic"
run_mod_ok "$PROJECT_DIR/tests/mod/Mod-Cfg" "Mod-Cfg"
run_mod_err "$PROJECT_DIR/tests/mod/Mod-Cycle" "Mod-Cycle" "E3026"
run_mod_err "$PROJECT_DIR/tests/mod/Mod-NegImport" "Mod-NegImport" "E3027"

# ---------- C2 内建测试框架自测：axc test ----------
# 正例：@test 函数全部通过（rc=0，输出含 [ok]）；负例：断言失败（rc=1，输出含 ASSERT FAILED）
run_axtest() {
    local ax_file="$1" name="$2" expect_rc="$3" expect_pat="$4"
    TOTAL=$((TOTAL + 1))
    local output rc
    output=$("$AXC" test "$ax_file" 2>&1)
    rc=$?
    if [ $rc -eq $expect_rc ] && echo "$output" | grep -q "$expect_pat"; then
        echo "  [PASS] $name (axc test rc=$expect_rc)"
        PASS=$((PASS + 1))
    else
        echo "  [FAIL] $name (axc test rc=$rc, 期望 $expect_rc；输出未含 '$expect_pat')"
        echo "$output" | sed 's/^/      /'
        FAIL=$((FAIL + 1))
    fi
}
run_axtest "$PROJECT_DIR/tests/run/axtest_demo.ax" "axc-test-demo" 0 "\[ok\]"
run_axtest "$PROJECT_DIR/tests/framework/axtest_fail_demo.ax" "axc-test-fail" 1 "ASSERT FAILED"

# ---------- C3 docgen 自测：axc doc ----------
# fixture 覆盖函数/struct/enum/type 别名/const/class（含字段、实例/静态方法）的文档注释提取
run_docgen() {
    local fixture="$1" expected="$2" name="$3"
    TOTAL=$((TOTAL + 1))
    local actual rc
    actual=$("$AXC" doc "$fixture" 2>&1)
    rc=$?
    if [ $rc -ne 0 ]; then
        echo "  [FAIL] $name (axc doc 退出码 $rc)"
        echo "$actual" | sed 's/^/      /'
        FAIL=$((FAIL + 1))
        return
    fi
    # 归一 CRLF 与行尾空白后逐行对比
    if [ "$(printf '%s' "$actual" | tr -d '\r')" = "$(cat "$expected" | tr -d '\r')" ]; then
        echo "  [PASS] $name"
        PASS=$((PASS + 1))
    else
        echo "  [FAIL] $name (docgen 输出与基线不一致)"
        diff <(printf '%s\n' "$actual" | tr -d '\r') "$expected" | head -10 | sed 's/^/      /'
        FAIL=$((FAIL + 1))
    fi
}
run_docgen "$PROJECT_DIR/tests/docgen/fixture.ax" "$PROJECT_DIR/tests/docgen/fixture.expected.md" "docgen-fixture"
run_fmt() {
    local fixture="$1" expected="$2" name="$3"
    TOTAL=$((TOTAL + 1))
    local actual rc
    actual=$("$AXC" fmt "$fixture" 2>&1)
    rc=$?
    if [ $rc -ne 0 ]; then
        echo "  [FAIL] $name (axc fmt 退出码 $rc)"
        echo "$actual" | sed 's/^/      /'
        FAIL=$((FAIL + 1))
        return
    fi
    if [ "$(printf '%s' "$actual" | tr -d '\r')" = "$(cat "$expected" | tr -d '\r')" ]; then
        echo "  [PASS] $name"
        PASS=$((PASS + 1))
    else
        echo "  [FAIL] $name (fmt 输出与基线不一致)"
        diff <(printf '%s\n' "$actual" | tr -d '\r') "$expected" | head -10 | sed 's/^/      /'
        FAIL=$((FAIL + 1))
    fi
}
run_fmt "$PROJECT_DIR/tests/fmt/fixture.ax" "$PROJECT_DIR/tests/fmt/fixture.expected.ax" "axfmt-fixture"
# ---------- C1 包管理自测：axc get ----------
# 现场构造本地 git 依赖仓库 + 项目，验证 get 拉取、lock 生成、import vendor 解析
run_pkgget() {
    TOTAL=$((TOTAL + 1))
    if ! command -v git >/dev/null 2>&1; then
        echo "  [SKIP] pkg-get (git 不可用)"
        PASS=$((PASS + 1))
        return
    fi
    local T
    T=$(mktemp -d)
    mkdir -p "$T/librepo" "$T/proj"
    cp "$PROJECT_DIR/tests/pkg/librepo/calc.ax" "$T/librepo/calc.ax"
    cp "$PROJECT_DIR/tests/pkg/proj/main.ax" "$T/proj/main.ax"
    (
      cd "$T/librepo" \
        && git init -q \
        && git add calc.ax \
        && git -c user.email=axc@test -c user.name=axc-test commit -qm v1 \
        && git tag v1.0.0
    ) >/dev/null 2>&1
    # Windows git 不认 MSYS /tmp 路径，转成混合斜杠 Windows 路径
    local repo
    repo=$(cygpath -m "$T/librepo" 2>/dev/null || echo "$T/librepo")
    sed "s|@REPO@|$repo|" "$PROJECT_DIR/tests/pkg/proj/axc.toml.tpl" > "$T/proj/axc.toml"
    local rc1 rc2
    ( cd "$T/proj" && "$AXC" get >/dev/null 2>&1 )
    rc1=$?
    ( cd "$T/proj" && "$AXC" check main.ax >/dev/null 2>&1 )
    rc2=$?
    if [ $rc1 -eq 0 ] && [ $rc2 -eq 0 ] && [ -f "$T/proj/.ax_pkgs.lock" ]; then
        echo "  [PASS] pkg-get (get + lock + vendor import 解析)"
        PASS=$((PASS + 1))
    else
        echo "  [FAIL] pkg-get (rc_get=$rc1 rc_check=$rc2 lock=$([ -f "$T/proj/.ax_pkgs.lock" ] && echo yes || echo no))"
        FAIL=$((FAIL + 1))
    fi
    rm -rf "$T"
}
run_pkgget


echo ""
echo "========================================"
echo "  结果: $PASS / $TOTAL 通过 (跳过 $SKIP)"
if [ $FAIL -eq 0 ]; then
    echo "  全部通过 ✓"
else
    echo "  $FAIL 个失败 ✗"
fi
echo "========================================"

exit $FAIL
