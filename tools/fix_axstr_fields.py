#!/usr/bin/env python3
"""
将 axc/rtc/ 下的 C 源码中 ax_str 的旧字段访问 (.p / .len) 替换为 accessor 调用。
ax_str 字段：tag + union{ heap, buf }，accessor: ax_str_data(s), ax_str_len(s), ax_str_empty().
ax_arr 字段：.data / .len / .cap，不受影响。

策略：
1. 扫描每个 .c 文件，收集所有出现 .p 或 ->p 的标识符名 -> 这些是 ax_str 变量。
2. 对这些 ax_str 变量：
   - var.p      -> ax_str_data(var)
   - var->p     -> ax_str_data(*var)
   - var.p[...] -> ax_str_data(var)[...]
   - var.len    -> ax_str_len(var)
   - var->len   -> ax_str_len(*var)
   - var.p = NULL; var.len = 0;  -> var = ax_str_empty();
3. 对 ax_str 直接构造模式 `ax_str var; var.p = ...; var.len = ...;` 打印警告，需人工处理。
4. .len 出现在非 ax_str 变量（如 ax_arr 的 .len）时保持不变。
"""

import os
import re
import sys

RT_DIR = r"D:\Project\axlang\axc\rtc"

# 匹配 var.p 或 var->p，其中 var 是标识符
P_FIELD = re.compile(r'(\w+)(?:->|\.)p\b')
# 匹配 var.len 或 var->len，其中 var 是标识符
LEN_FIELD = re.compile(r'(\w+)(?:->|\.)len\b')
# 匹配 `var.p = NULL; var.len = 0;` 模式
EMPTY_PATTERN = re.compile(r'(\w+)\.p\s*=\s*NULL\s*;\s*\1\.len\s*=\s*0\s*;')
# 匹配 `ax_str var; var.p = ...; var.len = ...;` 直接构造模式
DIRECT_CONSTRUCT = re.compile(r'ax_str\s+(\w+)\s*;\s*\1\.p\s*=')

def process_file(filepath):
    with open(filepath, 'r', encoding='utf-8') as f:
        content = f.read()

    # 第一步：找出所有 ax_str 变量名（通过 .p / ->p 访问）
    axstr_vars = set()
    for m in P_FIELD.finditer(content):
        axstr_vars.add(m.group(1))

    if not axstr_vars:
        return  # 无 ax_str 字段访问，跳过

    original = content

    # 第二步：替换 `var.p = NULL; var.len = 0;` -> `var = ax_str_empty();`
    for var in axstr_vars:
        content = re.sub(
            r'\b' + re.escape(var) + r'\.p\s*=\s*NULL\s*;\s*' + re.escape(var) + r'\.len\s*=\s*0\s*;',
            var + ' = ax_str_empty();',
            content
        )

    # 第三步：替换 var.p 和 var->p
    # var.p[...] 需要特殊处理：var.p[idx] -> ax_str_data(var)[idx]
    for var in sorted(axstr_vars, key=len, reverse=True):
        # var.p[idx] -> ax_str_data(var)[idx]
        content = re.sub(
            r'\b' + re.escape(var) + r'\.p\s*\[',
            'ax_str_data(' + var + ')[',
            content
        )
        # var.p (not followed by [) -> ax_str_data(var)
        content = re.sub(
            r'\b' + re.escape(var) + r'\.p\b(?!\s*\])',
            'ax_str_data(' + var + ')',
            content
        )
        # var->p[idx] -> ax_str_data(*var)[idx]
        content = re.sub(
            r'\b' + re.escape(var) + r'->p\s*\[',
            'ax_str_data(*' + var + ')[',
            content
        )
        # var->p (not followed by [) -> ax_str_data(*var)
        content = re.sub(
            r'\b' + re.escape(var) + r'->p\b(?!\s*\])',
            'ax_str_data(*' + var + ')',
            content
        )

    # 第四步：替换 var.len 和 var->len (仅对 ax_str 变量)
    for var in sorted(axstr_vars, key=len, reverse=True):
        # var.len -> ax_str_len(var)
        content = re.sub(
            r'\b' + re.escape(var) + r'\.len\b',
            'ax_str_len(' + var + ')',
            content
        )
        # var->len -> ax_str_len(*var)
        content = re.sub(
            r'\b' + re.escape(var) + r'->len\b',
            'ax_str_len(*' + var + ')',
            content
        )

    # 第五步：检测直接构造模式 ax_str var; var.p = ...
    for var in axstr_vars:
        if DIRECT_CONSTRUCT.search(content):
            print(f"  WARN: {filepath}: 发现 ax_str 直接构造模式 '{var}.p = ...', 需人工检查")

    if content != original:
        with open(filepath, 'w', encoding='utf-8') as f:
            f.write(content)
        print(f"  修改: {filepath}")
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
                if process_file(fpath):
                    changed += 1
    print(f"\n完成: {changed}/{total} 个文件被修改")

if __name__ == '__main__':
    main()
