#!/usr/bin/env python3
# T-1: 把测试文件中残留的 `Type name = expr` 替换为 `var name = expr`。
# 仅处理行首的局部变量声明：缩进 + 类型名 + 空格 + 变量名 + =
# 支持的类型名：int8/int16/int32/int64/uint8/uint16/uint32/uint64/
#   float32/float64/byte/decimal/string?/int/float/string/bool/char/
#   double/long/short/unsigned/signed/void
# 不处理 const Type name =、int[] arr = 等（它们不触发 E4001，不在 T-1 范围内）。

import re
import sys

# 长类型名优先，避免 int 匹配到 int8 的前缀
TYPE_NAMES = [
    "int8", "int16", "int32", "int64",
    "uint8", "uint16", "uint32", "uint64",
    "float32", "float64",
    "string?", "byte", "decimal",
    "int", "float", "string", "bool", "char",
    "double", "long", "short", "unsigned", "signed", "void",
]

# 构造正则：^(\s*)(TYPE_NAME)\s+(\w+)\s*=
# string? 中的 ? 需转义
escaped = "|".join(re.escape(t) for t in TYPE_NAMES)
LINE_RE = re.compile(r"^(\s*)(" + escaped + r")\s+([A-Za-z_][A-Za-z0-9_]*)\s*=")


def fix_file(path):
    with open(path, "r", encoding="utf-8") as f:
        lines = f.readlines()

    changed = False
    new_lines = []

    for line in lines:
        m = LINE_RE.match(line)
        if not m:
            new_lines.append(line)
            continue

        indent = m.group(1)
        var_name = m.group(3)
        # 从 "=" 之后开始保留原始右侧（包括 "=" 本身和后续表达式）
        eq_pos = line.index("=", m.end() - 1)
        rest = line[eq_pos:]  # "= expr..."
        new_lines.append(f"{indent}var {var_name} {rest}")
        changed = True

    if changed:
        with open(path, "w", encoding="utf-8") as f:
            f.writelines(new_lines)
        print(f"FIXED: {path}")
    else:
        print(f"NOCHANGE: {path}")


if __name__ == "__main__":
    paths = sys.argv[1:]
    if not paths:
        print("用法: python fix_t1_vars.py <file1.ax> [file2.ax ...]")
        sys.exit(1)
    for p in paths:
        fix_file(p)
