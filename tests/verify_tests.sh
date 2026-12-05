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

PASS=0; FAIL=0; TOTAL=0; SKIP=0

ok()  { echo "  [PASS] $1"; PASS=$((PASS + 1)); TOTAL=$((TOTAL + 1)); }
fail() { echo "  [FAIL] $1"; FAIL=$((FAIL + 1)); TOTAL=$((TOTAL + 1)); }
skip_() { echo "  [SKIP] $1"; SKIP=$((SKIP + 1)); TOTAL=$((TOTAL + 1)); }

# 预期非零退出码的陷阱文件（运行期 trap / 数据溢出等）
expect_rc_for() {
    case "$1" in
        array_bounds.ax|int_overflow.ax|stack_overflow_test.ax|panic_test.ax\
        |classic_boundary_pass.ax|classic_div_zero_pass.ax|classic_array_safety_pass.ax\
        |classic_robustness_pass.ax) echo "2" ;;
        *) echo "0" ;;
    esac
}

verify_run() {
    local ax_file="$1" name out_file expect_rc actual rc expected test_dir extra_flags
    name=$(basename "$ax_file")
    out_file="${ax_file%.ax}.out"
    if [ ! -f "$out_file" ]; then skip_ "$name (.out not found)"; return; fi
    expect_rc=$(expect_rc_for "$name")
    test_dir=$(dirname "$ax_file")
    extra_flags=""
    case "$name" in stack_overflow_test.ax) extra_flags="--stack-check" ;; esac
    actual=$(cd "$test_dir" && timeout 30 "$AXC" run $extra_flags "$name" 2>/dev/null)
    rc=$?
    if [ $rc -ne $expect_rc ]; then
        fail "$name (axc run rc=$rc, 期望 $expect_rc)"
        return
    fi
    expected=$(norm "$(cat "$out_file")")
    actual=$(norm "$actual")
    if [ "$actual" = "$expected" ]; then ok "$name"; else fail "$name (output mismatch)"; fi
}

verify_check() {
    local ax_file="$1" name expect output rc
    name=$(basename "$ax_file")
    expect=$(head -n 1 "$ax_file" | sed -n 's|.*EXPECT: *\(E[0-9][0-9]*\).*|\1|p')
    output=$("$AXC" check "$ax_file" 2>&1)
    rc=$?
    if [ -z "$expect" ]; then
        skip_ "$name (无 EXPECT 码)"
        return
    fi
    if [ $rc -ne 0 ] && echo "$output" | grep -q "$expect"; then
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
        case "$test_dir" in
            *run*)   verify_run "$f" ;;
            *sema*|*lex*|*parse*|*own*) verify_check "$f" ;;
            *)       verify_run "$f" ;;
        esac
    done
done

echo ""
echo "========================================"
echo "  结果: $PASS / $TOTAL 通过 (跳过 $SKIP, 失败 $FAIL)"
if [ $FAIL -eq 0 ]; then echo "  全部通过 ✓"; else echo "  $FAIL 个失败 ✗"; fi
echo "========================================"
exit $FAIL
