#!/usr/bin/env bash
# rebuild_std.sh —— 重新预编译 axlang 标准库
# 用途：修改标准库 .ax 源码后，先清理 dist/axc/lib/gen/ 缓存，
#       再执行 axc compile-std 重新生成 .c 并编译全部 .o
# 避免 precompile_lib() 命中陈旧 .c 缓存导致链接旧版本符号的问题。
set -euo pipefail

# 脚本所在目录的上一级即为项目根目录
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${ROOT}"

AXC="./dist/axc"

if [[ ! -x "${AXC}" ]]; then
    echo "[错误] 未找到可执行的 ${AXC}，请先构建编译器。" >&2
    exit 1
fi

echo "[1/2] 清理标准库预转译缓存 dist/axc/lib/gen/ ..."
if [[ -d "dist/axc/lib/gen" ]]; then
    rm -rf "dist/axc/lib/gen"
    echo "       已删除。"
else
    echo "       目录不存在，跳过。"
fi

echo "[2/2] 重新预编译标准库 (axc compile-std) ..."
"${AXC}" compile-std

echo "[完成] 标准库已重新预编译，后续 axc run/build 将使用新缓存。"
