#!/usr/bin/env bash
# 完整运行 Stage Run 测试，找出所有失败
set -u
AXC="./dist/axc.exe"
PASS=0
FAIL=0
TOTAL=0
FAIL_LIST=()

for f in tests/run/*.ax; do
  [ -f "$f" ] || continue
  base=$(basename "$f")
  TOTAL=$((TOTAL + 1))
  out=$("$AXC" run "$f" 2>&1)
  rc=$?
  out_file="${f%.ax}.out"
  if [ $rc -ne 0 ]; then
    # 若存在 .out 文件，仍比对输出：预期陷阱测试（rc=2 等）若输出匹配则视为通过
    if [ -f "$out_file" ]; then
      expected=$(tr -d '\r' < "$out_file")
      actual=$(echo "$out" | tr -d '\r')
      if [ "$actual" = "$expected" ]; then
        echo "[PASS] $base"
        PASS=$((PASS + 1))
        continue
      else
        echo "[FAIL diff] $base"
        diff <(echo "$expected") <(echo "$actual") | head -5
        FAIL_LIST+=("$base: output mismatch")
        FAIL=$((FAIL + 1))
        continue
      fi
    fi
    echo "[FAIL rc=$rc] $base"
    echo "      $(echo "$out" | head -1)"
    FAIL_LIST+=("$base: rc=$rc")
    FAIL=$((FAIL + 1))
    continue
  fi
  if [ -f "$out_file" ]; then
    # 比对输出（忽略 CRLF/LF 差异）
    expected=$(tr -d '\r' < "$out_file")
    actual=$(echo "$out" | tr -d '\r')
    if [ "$actual" = "$expected" ]; then
      echo "[PASS] $base"
      PASS=$((PASS + 1))
    else
      echo "[FAIL diff] $base"
      diff <(echo "$expected") <(echo "$actual") | head -5
      FAIL_LIST+=("$base: output mismatch")
      FAIL=$((FAIL + 1))
    fi
  else
    echo "[PASS(no .out)] $base rc=$rc"
    PASS=$((PASS + 1))
  fi
done

echo ""
echo "================ 结果汇总 ================"
echo "总计: $TOTAL  通过: $PASS  失败: $FAIL"
if [ ${#FAIL_LIST[@]} -gt 0 ]; then
  echo ""
  echo "失败列表:"
  for item in "${FAIL_LIST[@]}"; do
    echo "  - $item"
  done
fi
