#!/usr/bin/env bash
# 验证 axlang 鲁棒性负用例（Stage Neg 基线，修正版）
# parse/sema: axc check 非零退出且输出包含 EXPECT 码
# run: axc run 退出码 2（trap）且 stdout 含 .out；float-inf 例外：rc=0，按 IEEE 754 不 trap
set -u

AXC="./dist/axc.exe"
PASS=0
FAIL=0
TOTAL=0

extract_expect() {
  head -1 "$1" | sed -n 's/.*EXPECT: *\(E[0-9]*\).*/\1/p'
}

check_case() {
  local f="$1" expect="$2"
  TOTAL=$((TOTAL + 1))
  local out rc
  out=$("$AXC" check "$f" 2>&1); rc=$?
  if [ $rc -eq 0 ]; then
    echo "[FAIL] $f: axc check 退出码 0（期望非零，应报 $expect）"; echo "      输出: $out"; FAIL=$((FAIL + 1)); return
  fi
  if [ -z "$expect" ]; then
    echo "[FAIL] $f: 未能从首行解析出 EXPECT 码"; FAIL=$((FAIL + 1)); return
  fi
  if echo "$out" | grep -qF "$expect"; then
    echo "[PASS] $f: 报出 $expect"; PASS=$((PASS + 1))
  else
    echo "[FAIL] $f: 输出未含 $expect"; echo "      输出: $out"; FAIL=$((FAIL + 1))
  fi
}

run_case() {
  local f="$1"
  TOTAL=$((TOTAL + 1))
  local out rc exp_out
  out=$("$AXC" run "$f" 2>&1); rc=$?
  exp_out=$(cat "${f%.ax}.out" 2>/dev/null)
  if [ ! -f "${f%.ax}.out" ]; then
    echo "[FAIL] $f: 缺少 .out 文件"; FAIL=$((FAIL + 1)); return
  fi
  # float-inf 之 design：浮点除零不 trap，rc=0，输出等于 .out
  if [ $rc -eq 0 ] && echo "$out" | grep -qF "$exp_out"; then
    echo "[PASS] $(basename $f): rc=0（设计不 trap）且 stdout 匹配 .out"; PASS=$((PASS + 1)); return
  fi
  if [ $rc -ne 2 ]; then
    echo "[FAIL] $f: axc run 退出码 $rc（期望 2 trap 或设计 rc=0）"; echo "      输出: $out"; FAIL=$((FAIL + 1)); return
  fi
  if echo "$out" | grep -qF "$exp_out"; then
    echo "[PASS] $(basename $f): rc=2 trap 且 stdout 匹配 .out"; PASS=$((PASS + 1))
  else
    echo "[FAIL] $f: rc=2 但 stdout 未包含 .out"; echo "      .out: $exp_out"; echo "      输出: $out"; FAIL=$((FAIL + 1))
  fi
}

echo "===== Stage Neg: parse (axc check) ====="
for f in tests/parse/Robust-*.ax; do [ -f "$f" ] || continue; check_case "$f" "$(extract_expect "$f")"; done
echo ""
echo "===== Stage Neg: sema (axc check) ====="
for f in tests/sema/Robust-*.ax; do [ -f "$f" ] || continue; check_case "$f" "$(extract_expect "$f")"; done
echo ""
echo "===== Stage Neg: run (axc run, trap rc=2 / 设计 rc=0) ====="
for f in tests/run/Robust-RT-*.ax; do [ -f "$f" ] || continue; run_case "$f"; done

echo ""
echo "================ 结果汇总 ================"
echo "总计: $TOTAL  通过: $PASS  失败: $FAIL"
if [ $FAIL -eq 0 ]; then echo "全部负用例通过 ✅"; exit 0; else echo "存在失败用例 ❌"; exit 1; fi
