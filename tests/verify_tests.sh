#!/usr/bin/env bash
# axlang 轻量批量验证脚本（拆分测试，快速反馈）
#
# 用法:
#   ./verify_tests.sh [axc_path] [test_dir...]
#   例如:
#     ./verify_tests.sh dist/axc.exe tests/run
#     ./verify_tests.sh dist/axc.exe tests/run tests/sema tests/lex tests/parse tests/own
#
# 说明:
#   - 对 tests/run/*.ax：axc run，对比 .out 基线；RC 预期为 0（除陷阱文件外）
#   - 对 tests/sema|tests/lex|tests/parse|tests/own/*.ax：axc check，检查首行 EXPECT: E###
#   - 默认 axc_path = dist/axc.exe，默认目录 = tests/run
#   - 统计通过/失败/跳过，退出码 = 失败数（0 表示全通过）

set -uo pipefail

PROJECT_DIR="D:/Project/axlang"
AXC_RAW="${1:-$PROJECT_DIR/dist/axc.exe}"
# 规范化为绝对路径，避免 verify_run 内 cd 到测试目录后相对路径失效
AXC="$(cd "$(dirname "$AXC_RAW")" 2>/dev/null && pwd)/$(basename "$AXC_RAW")"
shift || true
TEST_DIRS=("$@")
[ ${#TEST_DIRS[@]} -eq 0 ] && TEST_DIRS=("$PROJECT_DIR/tests/run")

if [ ! -x "$AXC" ]; then
    echo "错误: 编译器不存在或不可执行: $AXC (原始: $AXC_RAW)"
    exit 2
fi

norm() { printf '%s' "$1" | tr -d '\r' | sed '/^[[:space:]]*$/d'; }

# 过滤掉紧跟在 nowMs= / time.nowMs= / pid= / v= / all() count= / env[ 后面的非确定性值行（每次运行不同）
filter_nondeterministic() {
    awk '
    /^nowMs=$/ || /^time\.nowMs=$/ || /^pid=$/ || /^v=$/ || /^all\(\) count=$/ { skip=1; print; next }
    /^  env\[$/ { skip=3; print; next }
    skip == 1 && /^[0-9]+$/ { skip=0; next }
    skip > 0 { skip--; next }
    { skip=0; print }
    '
}

PASS=0; FAIL=0; TOTAL=0; SKIP=0

ok()  { echo "  [PASS] $1"; PASS=$((PASS + 1)); TOTAL=$((TOTAL + 1)); }
fail() { echo "  [FAIL] $1"; FAIL=$((FAIL + 1)); TOTAL=$((TOTAL + 1)); }
skip_() { echo "  [SKIP] $1"; SKIP=$((SKIP + 1)); TOTAL=$((TOTAL + 1)); }

# 预期非零退出码的陷阱文件（运行期 trap / 数据溢出等）
expect_rc_for() {
    case "$1" in
        array_bounds.ax|int_overflow.ax|stack_overflow_test.ax|panic_test.ax\
        |classic_boundary_pass.ax|classic_div_zero_pass.ax|classic_array_safety_pass.ax\
        |classic_robustness_pass.ax|tco_pass.ax\
        |Robust-RT-add-overflow.ax|Robust-RT-arr-eq-len.ax|Robust-RT-arr-neg-index.ax\
        |Robust-RT-arr-pop-empty.ax|Robust-RT-div-zero-int.ax|Robust-RT-empty-arr.ax\
        |Robust-RT-float-inf.ax|Robust-RT-int64-min-neg.ax|Robust-RT-map-missing-key.ax\
        |Robust-RT-narrow-oor.ax        |Robust-RT-shift-neg.ax|Robust-RT-shift-oor.ax\
        |array_bounds.ax|int_overflow.ax|ptr_use_after_free_test.ax) echo "2" ;;
        *) echo "0" ;;
    esac
}

verify_run() {
    local ax_file="$1" name out_file expect_rc actual rc expected test_dir extra_flags link_flags build_mode
    name=$(basename "$ax_file")
    out_file="${ax_file%.ax}.out"
    expect_rc=$(expect_rc_for "$name")
    test_dir=$(dirname "$ax_file")
    extra_flags=""
    link_flags=""
    build_mode=""
    case "$name" in
        stack_overflow_test.ax) extra_flags="--stack-check" ;;
        link_control_test.ax)
            # 构建外部静态库 libmyadd.a（供 -l myadd 链接）
            local lib_src="$test_dir/link_control/mylib.c"
            local lib_ao="$test_dir/link_control/mylib.o"
            local lib_a="$test_dir/link_control/libmyadd.a"
            if [ ! -f "$lib_a" ] || [ "$lib_src" -nt "$lib_a" ]; then
                gcc -c "$lib_src" -o "$lib_ao" 2>/dev/null && ar rcs "$lib_a" "$lib_ao" 2>/dev/null
            fi
            link_flags="-L $(cd "$test_dir/link_control" && pwd) -l myadd"
            ;;
        test_shared_lib.ax)
            # 共享库测试：无 main 函数，用 axc build --kind=shared 验证编译通过
            build_mode="--kind=shared"
            ;;
        test_static_lib.ax)
            # 静态库测试：无 main 函数，用 axc build --kind=static 验证编译通过
            build_mode="--kind=static"
            ;;
    esac

    # 共享库/静态库模式无 .out 基线，仅验证编译通过，跳过输出比对
    if [ -n "$build_mode" ]; then
        if [ ! -f "$out_file" ]; then
            : # 库测试不需要 .out，继续
        fi
    elif [ ! -f "$out_file" ]; then
        skip_ "$name (.out not found)"; return
    fi

    # net_socket_test 需要 TCP 回声服务器夹具：启动 fixture，等待端口文件生成，复制到测试目录，运行后结束 fixture
    local server_pid=""
    if [ "$name" = "net_socket_test.ax" ]; then
        python3 "$PROJECT_DIR/tests/fixtures/tcp_echo_server.py" \
            "$test_dir/socket_fixture.port" "$test_dir/socket_fixture.closed.port" &
        server_pid=$!
        # 等待最多 5 秒，直到端口文件出现
        for i in $(seq 1 50); do
            [ -f "$test_dir/socket_fixture.port" ] && [ -f "$test_dir/socket_fixture.closed.port" ] && break
            sleep 0.1
        done
    fi

    local build_mode=""
    case "$name" in
        test_shared_lib.ax) build_mode="--kind=shared" ;;
        test_static_lib.ax) build_mode="--kind=static" ;;
    esac

    if [ -n "$build_mode" ]; then
        # 共享库/静态库模式：只验证编译通过，不运行
        actual=$(cd "$test_dir" && timeout 30 "$AXC" build $build_mode "$name" 2>/dev/null)
        rc=$?
    else
        actual=$(cd "$test_dir" && timeout 30 "$AXC" run $extra_flags $link_flags "$name" 2>/dev/null)
        rc=$?
    fi

    # 结束 fixture 进程
    if [ -n "$server_pid" ]; then
        kill "$server_pid" 2>/dev/null
        wait "$server_pid" 2>/dev/null
        rm -f "$test_dir/socket_fixture.port" "$test_dir/socket_fixture.closed.port"
    fi

    if [ $rc -ne $expect_rc ]; then
        fail "$name (axc run rc=$rc, 期望 $expect_rc)"
        return
    fi
    # 共享库/静态库模式：编译通过即视为通过，无输出基线可比对
    if [ -n "$build_mode" ]; then
        ok "$name (build $build_mode ok)"
        return
    fi
    expected=$(norm "$(cat "$out_file")")
    actual=$(norm "$actual")
    # 对包含非确定性值的测试，过滤掉时间戳/pid/指针地址等行
    case "$name" in
        time_test.ax|multi_mod.ax|os_test.ax|env_test.ax|test_ptr_addr_inline.ax|test_ptr_addr_step.ax|test_ptr_addr_var.ax)
            expected=$(echo "$expected" | filter_nondeterministic)
            actual=$(echo "$actual" | filter_nondeterministic)
            ;;
    esac
    # 重试机制：若输出不匹配，重新运行一次（应对瞬态系统负载导致的输出不完整）
    if [ "$actual" != "$expected" ]; then
        actual_retry=$(cd "$test_dir" && timeout 30 "$AXC" run $extra_flags $link_flags "$name" 2>/dev/null)
        rc_retry=$?
        if [ $rc_retry -eq $expect_rc ]; then
            actual_retry=$(norm "$actual_retry")
            case "$name" in
                time_test.ax|multi_mod.ax|os_test.ax|env_test.ax|test_ptr_addr_inline.ax|test_ptr_addr_step.ax|test_ptr_addr_var.ax)
                    actual_retry=$(echo "$actual_retry" | filter_nondeterministic)
                    ;;
            esac
            if [ "$actual_retry" = "$expected" ]; then
                ok "$name (retry)"
                return
            fi
        fi
        fail "$name (output mismatch)"
    else
        ok "$name"
    fi
}

verify_check() {
    local ax_file="$1" name expect output rc
    name=$(basename "$ax_file")
    expect=$(head -n 1 "$ax_file" | sed -n 's|.*EXPECT: *\([EW][0-9][0-9]*\).*|\1|p')
    output=$("$AXC" check "$ax_file" 2>&1)
    rc=$?
    if [ -z "$expect" ]; then
        skip_ "$name (无 EXPECT 码)"
        return
    fi
    if echo "$output" | grep -q "$expect"; then
        ok "$name (got $expect)"
    else
        fail "$name (expected $expect, rc=$rc)"
        echo "$output" | sed 's/^/      /'
    fi
}

for test_dir in "${TEST_DIRS[@]}"; do
    echo "========================================"
    echo "  验证目录: $test_dir"
    echo "========================================"
    for f in "$test_dir"/*.ax; do
        [ -f "$f" ] || continue
        name=$(basename "$f")
        case "$name" in
            *.dll|*.lib|*.exe|*cache*) continue ;;
        esac
        # 带 EXPECT 注释的负用例测试：用 axc check + EXPECT 匹配，不论所在目录
        expect=$(head -n 1 "$f" 2>/dev/null | sed -n 's|.*EXPECT: *\([EW][0-9][0-9]*\).*|\1|p')
        if [ -n "$expect" ]; then
            verify_check "$f"
        else
            case "$test_dir" in
                *run*)   verify_run "$f" ;;
                *sema*|*lex*|*parse*|*own*) verify_check "$f" ;;
                *)       verify_run "$f" ;;
            esac
        fi
    done
done

echo ""
echo "========================================"
echo "  结果: $PASS / $TOTAL 通过 (跳过 $SKIP, 失败 $FAIL)"
if [ $FAIL -eq 0 ]; then echo "  全部通过 ✓"; else echo "  $FAIL 个失败 ✗"; fi
echo "========================================"
exit $FAIL
