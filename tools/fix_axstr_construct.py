#!/usr/bin/env python3
"""
修复第一轮脚本留下的无效 C 代码：

模式 A: ax_str VAR; ax_str_data(VAR) = EXPR1; ax_str_len(VAR) = EXPR2;
        → ax_str VAR = ax_str_make_lit(EXPR1, EXPR2);

模式 B: STRUCT->ax_str_data(FIELD) = EXPR1; STRUCT->ax_str_len(FIELD) = EXPR2;
        → STRUCT->FIELD = ax_str_make_lit(EXPR1, EXPR2);

模式 C: ax_str_data(VAR) = EXPR;  (单独出现，非构造)
        → 需人工检查，打印警告
"""

import os
import re
import sys

RT_DIR = r"D:\Project\axlang\axc\rtc"

# 模式 A: ax_str VAR; ... ax_str_data(VAR) = EXPR1; ... ax_str_len(VAR) = EXPR2;
# 匹配：ax_str VAR;\s*...\s*ax_str_data(VAR) = EXPR1;\s*...\s*ax_str_len(VAR) = EXPR2;
PATTERN_A = re.compile(
    r'ax_str\s+(\w+)\s*;[^{}]*?ax_str_data\(\1\)\s*=\s*([^,;]+?)\s*;[^{}]*?ax_str_len\(\1\)\s*=\s*([^;]+?)\s*;',
    re.DOTALL
)

# 模式 B: STRUCT->ax_str_data(FIELD) = EXPR1; STRUCT->ax_str_len(FIELD) = EXPR2;
PATTERN_B = re.compile(
    r'(\w+)->ax_str_data\((\w+)\)\s*=\s*([^,;]+?)\s*;\s*\1->ax_str_len\(\2\)\s*=\s*([^;]+?)\s*;'
)

# 模式 C: 单独的 ax_str_data(VAR) = EXPR; (非构造上下文)
PATTERN_C = re.compile(r'ax_str_data\((\w+)\)\s*=\s*([^;]+?)\s*;')

def fix_file(filepath):
    with open(filepath, 'r', encoding='utf-8') as f:
        content = f.read()

    original = content
    count = 0

    # 先处理模式 B（结构体字段），因为模式 A 的正则可能误匹配
    def replace_B(m):
        nonlocal count
        count += 1
        struct_var = m.group(1)
        field = m.group(2)
        expr1 = m.group(3).strip()
        expr2 = m.group(4).strip()
        return f'{struct_var}->{field} = ax_str_make_lit({expr1}, {expr2});'

    content = PATTERN_B.sub(replace_B, content)

    # 再处理模式 A（直接构造）
    def replace_A(m):
        nonlocal count
        count += 1
        var = m.group(1)
        expr1 = m.group(2).strip()
        expr2 = m.group(3).strip()
        # 检查 expr1 是否是字符串字面量或静态地址，决定用 make_lit 还是 from_bytes
        # make_lit 不拥有缓冲，适合字面量；from_bytes 会拷贝，适合动态缓冲
        # 保守起见：若 expr1 是 (const uint8_t*)"..." 形式，用 make_lit；否则用 from_bytes
        if re.match(r'\(const\s+uint8_t\*\)"[^"]*"', expr1):
            return f'ax_str {var} = ax_str_make_lit({expr1}, {expr2});'
        else:
            return f'ax_str {var} = ax_str_from_bytes({expr1}, {expr2});'

    content = PATTERN_A.sub(replace_A, content)

    # 检查模式 C（单独的 ax_str_data 赋值，可能需要人工处理）
    for m in PATTERN_C.finditer(content):
        print(f"  WARN-C: {filepath}:{content[:m.start()].count(chr(10)) + 1}: 发现 ax_str_data({m.group(1)}) = {m.group(2)}; 可能需人工检查")

    if content != original:
        with open(filepath, 'w', encoding='utf-8') as f:
            f.write(content)
        print(f"  修复: {filepath} ({count} 处)")
        return True
    return False

def main():
    changed = 0
    total = 0
    for root, dirs, files in os.walk(RT_DIR):
        for fname in files:
            if fname.endswith('.c') or fname.endswith('.h'):
                total += 1
                fpath = os.path.join(root, fname)
                if fix_file(fpath):
                    changed += 1
    print(f"\n完成: {changed}/{total} 个文件被修改")

if __name__ == '__main__':
    main()
