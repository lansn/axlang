#!/usr/bin/env python3
# 批量移除 if/while/switch/match 条件中的外层括号
# 只处理 .ax 文件，跳过 .c 文件和注释/字符串内的内容

import os
import re

PROJECT_DIRS = [
    r"D:\Project\axlang\tests\run",
    r"D:\Project\axlang\axc\std",
    r"D:\Project\axlang\tests\parse",
    r"D:\Project\axlang\tests\sema",
]

KEYWORDS = ["if", "while", "switch", "match"]

def find_matching_paren(line, start):
    """从 start 位置（应该是 '(' 的位置）开始，找到匹配的 ')'。
    返回 (inner_start, inner_end, close_paren_pos) 或 None。
    inner_start = start + 1, inner_end = close_paren_pos - 1"""
    depth = 1
    i = start + 1
    n = len(line)
    in_string = False
    while i < n:
        c = line[i]
        if in_string:
            if c == '\\' and i + 1 < n:
                i += 2
                continue
            if c == '"':
                in_string = False
            i += 1
            continue
        if c == '"':
            in_string = True
            i += 1
            continue
        if c == '(':
            depth += 1
        elif c == ')':
            depth -= 1
            if depth == 0:
                return (start + 1, i, i)
        i += 1
    return None

def process_line(line):
    """处理单行，移除 if/while/switch/match 后的外层括号。
    跳过注释和字符串内的内容。"""
    
    result = []
    i = 0
    n = len(line)
    in_string = False
    in_comment = False
    
    while i < n:
        c = line[i]
        
        if in_comment:
            result.append(c)
            i += 1
            continue
        
        if in_string:
            result.append(c)
            if c == '\\' and i + 1 < n:
                result.append(line[i+1])
                i += 2
                continue
            if c == '"':
                in_string = False
            i += 1
            continue
        
        # 检查注释
        if c == '/' and i + 1 < n and line[i+1] == '/':
            in_comment = True
            result.append(c)
            i += 1
            continue
        
        # 检查字符串
        if c == '"':
            in_string = True
            result.append(c)
            i += 1
            continue
        
        # 检查关键字后跟空格*和(
        matched_kw = None
        for kw in KEYWORDS:
            kw_len = len(kw)
            if (i + kw_len <= n and
                line[i:i+kw_len] == kw and
                (i == 0 or (not line[i-1].isalnum() and line[i-1] != '_'))):
                # 检查关键字后是否有空格*和(
                j = i + kw_len
                while j < n and line[j] in (' ', '\t'):
                    j += 1
                if j < n and line[j] == '(':
                    matched_kw = kw
                    matched_kw_len = kw_len
                    paren_start = j
                    break
        
        if matched_kw:
            # 找到了关键字 + 空格* + (
            result.append(matched_kw)
            result.append(' ')  # 替换 ( 为单个空格
            i = paren_start + 1  # 跳过 (
            
            # 找到匹配的 )
            m = find_matching_paren(line, paren_start)
            if m:
                inner_start, inner_end, close_pos = m
                # 内容是 line[inner_start:inner_end]
                inner = line[inner_start:inner_end]
                result.append(inner)
                i = close_pos + 1  # 跳过 )
            else:
                # 没找到匹配的 ), 回滚
                result.pop()  # 移除刚加的空格
                i = paren_start
        else:
            result.append(c)
            i += 1
    
    new_line = ''.join(result)
    return new_line, new_line != line

def process_file(filepath):
    with open(filepath, 'r', encoding='utf-8') as f:
        lines = f.readlines()
    
    changed = False
    new_lines = []
    for line in lines:
        new_line, was_changed = process_line(line)
        if was_changed:
            changed = True
            print(f"  修改: {filepath}")
            print(f"    - {line.rstrip()[:100]}")
            print(f"    + {new_line.rstrip()[:100]}")
        new_lines.append(new_line)
    
    if changed:
        with open(filepath, 'w', encoding='utf-8') as f:
            f.writelines(new_lines)
    
    return changed

def main():
    count = 0
    for proj_dir in PROJECT_DIRS:
        for root, dirs, files in os.walk(proj_dir):
            for fname in sorted(files):
                if fname.endswith('.ax'):
                    fpath = os.path.join(root, fname)
                    if process_file(fpath):
                        count += 1
    print(f"\n共修改 {count} 个文件")

if __name__ == '__main__':
    main()
