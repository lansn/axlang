#!/usr/bin/env bash
# axlang 泄漏扫描脚本 —— 每次泄漏自动打印调用栈
#
# 用法:
#   ./leak_scan.sh [axc_path] [test_dir...]
#   例如:
#     ./leak_scan.sh dist/axc.exe tests/run
#     ./leak_scan.sh dist/axc.exe tests/run tests/mod
#
# 说明:
#   - 对每个 *.ax 用例，设置 AXC_TRACK_MEM=1 运行 axc run
#   - 解析 stderr 中的泄漏记录（leaked / callstack / total leaked）
#   - 有泄漏时自动打印调用栈（来自 ax_alloc_tracked 的 CaptureStackBackTrace）
#   - 每个用例最多运行 30 秒，超时视为 crash
#   - 统计 zero-leak / leaky / crash，退出码 = leaky 数（0 表示无泄漏）

set -uo pipefail

PROJECT_DIR="D:/Project/axlang"
AXC_RAW="${1:-$PROJECT_DIR/dist/axc.exe}"
AXC="$(cd "$(dirname "$AXC_RAW")" 2>/dev/null && pwd)/$(basename "$AXC_RAW")"
shift || true
TEST_DIRS=("$@")
[ ${#TEST_DIRS[@]} -eq 0 ] && TEST_DIRS=("$PROJECT_DIR/tests/run")

if [ ! -x "$AXC" ]; then
    echo "错误: 编译器不存在或不可执行: $AXC (原始: $AXC_RAW)"
    exit 2
fi

# 需外部夹具 / 有网络依赖 / 太慢，跳过
SKIP_NAMES="net_socket_test.ax link_control_test.ax math_big.ax math_test.ax net_http_get.ax"

RUN_TIMEOUT=30  # 秒

is_skipped() {
    local name="$1"
    for s in $SKIP_NAMES; do
        [ "$name" = "$s" ] && return 0
    done
    return 1
}

PASS=0; FAIL=0; TOTAL=0; SKIP=0; ZERO=0; LEAKY=0; CRASH=0
LEAKY_LIST=""

ok()  { echo "  [PASS] $1"; PASS=$((PASS + 1)); TOTAL=$((TOTAL + 1)); }
fail() { echo "  [FAIL] $1"; FAIL=$((FAIL + 1)); TOTAL=$((TOTAL + 1)); }
skip_() { echo "  [SKIP] $1"; SKIP=$((SKIP + 1)); TOTAL=$((TOTAL + 1)); }

echo "=========================================="
echo "  axlang leak scan (AXC_TRACK_MEM=1)"
echo "  Compiler: $AXC"
echo "  Per-case timeout: ${RUN_TIMEOUT}s"
echo "=========================================="

for TEST_DIR in "${TEST_DIRS[@]}"; do
    [ -d "$TEST_DIR" ] || { echo "跳过不存在的目录: $TEST_DIR"; continue; }
    echo ""
    echo "--- 目录: $TEST_DIR ---"

    for axfile in "$TEST_DIR"/*.ax; do
        [ -f "$axfile" ] || continue
        name="$(basename "$axfile")"

        is_skipped "$name" && { skip_ "$name (skip fixture)"; continue; }

        echo "  > $name"

        out_tmp="$(mktemp)"
        err_tmp="$(mktemp)"

        # 1) 先正常运行，确认基础可用（排除编译错误），取消追踪变量
        ( unset AXC_TRACK_MEM; timeout "$RUN_TIMEOUT" "$AXC" run "$axfile" >"$out_tmp" 2>"err_tmp" )
        rc_normal=$?

        # 2) 再追踪模式运行，捕获泄漏 + 调用栈
        ( AXC_TRACK_MEM=1 timeout "$RUN_TIMEOUT" "$AXC" run "$axfile" >"$out_tmp" 2>"$err_tmp" )
        rc_trace=$?

        # 超时判定（timeout 返回 124）
        if [ "$rc_trace" -eq 124 ] || [ "$rc_normal" -eq 124 ]; then
            CRASH=$((CRASH + 1))
            echo "    [CRASH] $name (timeout >${RUN_TIMEOUT}s)"
            fail "$name (timeout in traced mode)"
            rm -f "$out_tmp" "$err_tmp"
            continue
        fi

        content="$(cat "$err_tmp" 2>/dev/null)"

        is_crash=0
        if [ "$rc_trace" -ne 0 ] && [ "$rc_trace" -ne "$rc_normal" ]; then
            is_crash=1
        fi

        leak_count=0
        leak_bytes=0
        leak_entries=""

        if echo "$content" | grep -q "leaked allocation(s)"; then
            leak_count="$(echo "$content" | grep -c "leaked ")"

            # 总字节
            m="$(echo "$content" | grep -oE 'total leaked: [0-9]+ bytes' | head -1)"
            if [ -n "$m" ]; then
                leak_bytes="$(echo "$m" | grep -oE '[0-9]+')"
            fi

            # 提取每条泄漏记录：leaked 行 + 紧随其后的 callstack 行
            leak_entries="$(echo "$content" | sed -n '/leaked [0-9] bytes at /,/callstack:/p' | grep -E "leaked |callstack:")"
        fi

        rm -f "$out_tmp" "$err_tmp"

        if [ $is_crash -eq 1 ]; then
            CRASH=$((CRASH + 1))
            echo "    [CRASH] $name (trace rc=$rc_trace / normal rc=$rc_normal)"
            fail "$name (crash in traced mode)"
        elif [ "$leak_count" -gt 0 ]; then
            LEAKY=$((LEAKY + 1))
            LEAKY_LIST="$LEAKY_LIST $name ($leak_count alloc / $leak_bytes bytes)"
            echo "    [LEAKY] $name ($leak_count alloc / $leak_bytes bytes)"
            echo "$leak_entries" | sed 's/^/      /'
            fail "$name (leaked $leak_count alloc / $leak_bytes bytes)"
        else
            ZERO=$((ZERO + 1))
            echo "    [OK] $name"
        fi
    done
done

echo ""
echo "=========================================="
echo "  leak scan: zero-leak $ZERO / leaky $LEAKY / crash $CRASH (skip $SKIP)"
if [ "$LEAKY" -gt 0 ]; then
    echo "  leaky list: $LEAKY_LIST"
fi
echo "=========================================="

exit $LEAKY
