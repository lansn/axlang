#!/usr/bin/env python3
# 把 axlang std 库中显式类型局部变量声明改为 var，并处理 for <type> i =
# 支持：int name = / int[] name = / int[][] name = / bytes[] name = 等任意类型名

import re
import sys
import os

# 关键字不能作为类型名
KEYWORDS = {'for', 'if', 'else', 'while', 'return', 'var', 'const', 'break', 'continue',
            'defer', 'throw', 'try', 'catch', 'switch', 'case', 'default', 'unsafe',
            'with', 'select', 'go', 'async', 'await', 'lock', 'fn', 'class', 'struct',
            'union', 'enum', 'type', 'import', 'extern', 'macro', 'extension', 'static',
            'override', 'final', 'public', 'private', 'abstract', 'export', 'ref', 'is',
            'true', 'false', 'null', 'sizeof', 'alignof', 'offsetof'}

# 匹配：缩进 + 类型名(非关键字) + 可选的 [] 后缀 + 空格 + 变量名 + =
TYPE_RE = re.compile(r'^(\s*)([A-Za-z_][A-Za-z0-9_]*)(\[\])+\s+(\w+)\s*=')
SIMPLE_TYPE_RE = re.compile(r'^(\s*)([A-Za-z_][A-Za-z0-9_]*)\s+(\w+)\s*=')
FOR_INT_RE = re.compile(r'^(\s*)for\s+([A-Za-z_][A-Za-z0-9_]*)\s+(\w+)\s*=')

def is_keyword(word):
    return word in KEYWORDS

def fix_file(path):
    with open(path, 'r', encoding='utf-8') as f:
        lines = f.readlines()
    
    changed = False
    new_lines = []
    
    for line in lines:
        stripped = line.strip()
        
        # 跳过空行和注释行
        if not stripped or stripped.startswith('//') or stripped.startswith('*'):
            new_lines.append(line)
            continue
        
        # for <type> <var> = 替换（包括 for int i =、for var i = 等已处理的）
        m = FOR_INT_RE.match(line)
        if m:
            type_name = m.group(2)
            if is_keyword(type_name):
                new_lines.append(line)
                continue
            indent = m.group(1)
            var_name = m.group(3)
            rest = line[m.end()-1:]  # 从 "=" 开始
            new_lines.append(f'{indent}for var {var_name}{rest}')
            changed = True
            continue
        
        # 跳过包含 ( ) { 的行（函数签名等）
        if '(' in line and ')' in line and '{' in line:
            new_lines.append(line)
            continue
        
        # 数组类型局部变量：type[]... name = value
        m = TYPE_RE.match(line)
        if m:
            type_name = m.group(2)
            if is_keyword(type_name):
                new_lines.append(line)
                continue
            indent = m.group(1)
            var_name = m.group(4)
            rest = line[m.end()-1:]  # 从 "=" 开始
            new_lines.append(f'{indent}var {var_name}{rest}')
            changed = True
            continue
        
        # 简单类型局部变量：type name = value
        m = SIMPLE_TYPE_RE.match(line)
        if m:
            type_name = m.group(2)
            if is_keyword(type_name):
                new_lines.append(line)
                continue
            indent = m.group(1)
            var_name = m.group(3)
            rest = line[m.end()-1:]  # 从 "=" 开始
            new_lines.append(f'{indent}var {var_name}{rest}')
            changed = True
            continue
        
        new_lines.append(line)
    
    if changed:
        with open(path, 'w', encoding='utf-8') as f:
            f.writelines(new_lines)
        print(f"FIXED: {path}")
    else:
        print(f"NOCHANGE: {path}")

if __name__ == '__main__':
    paths = sys.argv[1:]
    if not paths:
        std_dir = 'D:/Project/axlang/axc/std'
        for root, _, files in os.walk(std_dir):
            for fn in sorted(files):
                if fn.endswith('.ax'):
                    fix_file(os.path.join(root, fn))
    else:
        for p in paths:
            fix_file(p)
