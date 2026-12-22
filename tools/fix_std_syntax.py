#!/usr/bin/env python3
"""
修正 migrate_std_syntax.py 留下的问题：

1. `const X  v` -> `const X = v`  (补回丢失的 =)
2. `for int i = A; i <= B; i++` -> `for i in A..B`  (处理含空格表达式)
3. 剩余的 `type var =` 局部变量声明 -> `var var =`
"""

import re
from pathlib import Path

STD_DIRS = [
    Path(r"D:/Project/axlang/axc/std"),
    Path(r"D:/Project/axlang/dist/axc/std"),
]

changed_files = []
total_changes = 0


def fix_file(path: Path):
    global total_changes
    text = path.read_text(encoding="utf-8")
    original = text
    changes = 0

    lines = text.split("\n")
    new_lines = []

    for line in lines:
        new_line = line

        # 1. 修正 const X  v -> const X = v
        # 匹配：const <name>  <value> （两个空格，无 =）
        m1 = re.match(r"^(\s*)const\s+(\w+)\s{2,}(\S.*)$", new_line)
        if m1:
            indent, name, val = m1.groups()
            new_line = f"{indent}const {name} = {val}"
            changes += 1

        # 2. 修正 for int i = A; i <= B; i++  -> for i in A..B
        # 处理含空格表达式：用非贪婪匹配
        m2 = re.match(
            r"^(\s*)for\s+int\s+(\w+)\s*=\s*(.+?)\s*;\s*\2\s*<=\s*(.+?)\s*;\s*\2\s*\+\+\s*\{?\s*$",
            new_line,
        )
        if m2:
            indent, var, start, end = m2.groups()
            new_line = f"{indent}for {var} in {start}..{end} {{  // TODO: check inclusive range"
            changes += 1

        # 3. 剩余的局部变量声明：type NAME = expr -> var NAME = expr
        # 只在语句行首（缩进后），类型为 string/int/bool/string[]/int[]
        m3 = re.match(r"^(\s*)(string|int|bool)\s+(\w+)\s*=", new_line)
        if m3:
            indent, _type, name = m3.groups()
            rest = new_line[m3.end():]
            new_line = f"{indent}var {name}={rest}"
            changes += 1

        m4 = re.match(r"^(\s*)(string|int)\[\]\s+(\w+)\s*=", new_line)
        if m4:
            indent, _type, name = m4.groups()
            rest = new_line[m4.end():]
            new_line = f"{indent}var {name}={rest}"
            changes += 1

        new_lines.append(new_line)

    text = "\n".join(new_lines)

    if text != original:
        path.write_text(text, encoding="utf-8")
        changed_files.append(str(path))
        total_changes += changes
        print(f"[FIXED] {path} ({changes} changes)")


def main():
    for std_dir in STD_DIRS:
        if not std_dir.exists():
            print(f"[SKIP] {std_dir} not found")
            continue
        for ax_file in sorted(std_dir.rglob("*.ax")):
            fix_file(ax_file)

    print(f"\n=== Summary: {len(changed_files)} files fixed, {total_changes} changes ===")


if __name__ == "__main__":
    main()
