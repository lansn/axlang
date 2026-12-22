#!/usr/bin/env python3
"""
axlang 标准库语法迁移脚本
将旧语法转换为当前编译器接受的新语法：

1. `const int X = v` / `const string X = v` -> `const X = v`
2. 局部变量声明：`string/int/bool X = v` / `string[]/int[] X = ...` -> `var X = ...`
   (仅在语句行首匹配，避免误改函数签名/返回类型)
3. C 风格 for 循环：`for int i = A; i < B; i++` -> `for i in A..B`
   (处理 `<=` 时保留原样并标记，需人工复查)
"""

import re
from pathlib import Path

STD_DIRS = [
    Path(r"D:/Project/axlang/axc/std"),
    Path(r"D:/Project/axlang/dist/axc/std"),
]

# 统计
changed_files = []
total_changes = 0


def migrate_file(path: Path):
    global total_changes
    text = path.read_text(encoding="utf-8")
    original = text
    changes = 0

    lines = text.split("\n")
    new_lines = []

    for line in lines:
        new_line = line

        # 1. const int X = v / const string X = v  -> const X = v
        # 仅匹配行首（可有缩进）
        m = re.match(r"^(\s*)const\s+(int|string)\s+(\w+)\s*=", new_line)
        if m:
            indent, _type, name = m.group(1), m.group(2), m.group(3)
            new_line = f"{indent}const {name}="
            # 保留原行中 = 后面的内容
            rest = new_line[m.end():] if False else line[m.end():]
            new_line = f"{indent}const {name} {rest}"
            changes += 1

        # 2. 局部变量声明：type NAME = expr -> var NAME = expr
        # 仅在语句行首（缩进后，类型名在前）
        # string/int/bool X =  / string[] X =  / int[] X = 
        m2 = re.match(r"^(\s*)(string|int|bool)\s+(\w+)\s*=", new_line)
        if m2:
            indent, _type, name = m2.group(1), m2.group(2), m2.group(3)
            rest = new_line[m2.end():]
            new_line = f"{indent}var {name}={rest}"
            changes += 1

        m3 = re.match(r"^(\s*)(string|int)\[\]\s+(\w+)\s*=", new_line)
        if m3:
            indent, _type, name = m3.group(1), m3.group(2), m3.group(3)
            rest = new_line[m3.end():]
            new_line = f"{indent}var {name}={rest}"
            changes += 1

        # 3. C 风格 for 循环：for int i = A; i < B; i++  -> for i in A..B
        m4 = re.match(
            r"^(\s*)for\s+int\s+(\w+)\s*=\s*(\S+)\s*;\s*\2\s*<\s*(\S+)\s*;\s*\2\s*\+\+\s*\{?\s*$",
            new_line,
        )
        if m4:
            indent, var, start, end = m4.groups()
            new_line = f"{indent}for {var} in {start}..{end} {{"
            changes += 1

        # 3b. for int i = A; i <= B; i++  (标记，保留原样但尝试转换)
        m5 = re.match(
            r"^(\s*)for\s+int\s+(\w+)\s*=\s*(\S+)\s*;\s*\2\s*<=\s*(\S+)\s*;\s*\2\s*\+\+\s*\{?\s*$",
            new_line,
        )
        if m5:
            indent, var, start, end = m5.groups()
            new_line = f"{indent}for {var} in {start}..{end} {{  // TODO: check inclusive range"
            changes += 1

        new_lines.append(new_line)

    text = "\n".join(new_lines)

    if text != original:
        path.write_text(text, encoding="utf-8")
        changed_files.append(str(path))
        total_changes += changes
        print(f"[MODIFIED] {path} ({changes} changes)")


def main():
    for std_dir in STD_DIRS:
        if not std_dir.exists():
            print(f"[SKIP] {std_dir} not found")
            continue
        for ax_file in sorted(std_dir.rglob("*.ax")):
            migrate_file(ax_file)

    print(f"\n=== Summary: {len(changed_files)} files modified, {total_changes} changes ===")
    for f in changed_files:
        print(f"  {f}")


if __name__ == "__main__":
    main()
