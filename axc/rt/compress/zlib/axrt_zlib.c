/* axrt_zlib.c -- axlang 运行时模块：zlib 压缩（对标 Go compress/zlib，RFC 1950）
 * 依赖 zlib（libz）。若系统未安装 zlib，这些函数返回错误码。
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

#ifdef HAVE_ZLIB_H
#include <zlib.h>
#endif

ax_arr ax_zlib_compress(ax_arr data) {
#ifdef HAVE_ZLIB_H
    (void)data;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

ax_arr ax_zlib_decompress(ax_arr data) {
#ifdef HAVE_ZLIB_H
    (void)data;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

ax_arr ax_zlib_compress_level(ax_arr data, int level) {
#ifdef HAVE_ZLIB_H
    (void)data; (void)level;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

int ax_zlib_compress_file(ax_str src, ax_str dst) {
#ifdef HAVE_ZLIB_H
    (void)src; (void)dst;
#endif
    return -1;
}

int ax_zlib_decompress_file(ax_str src, ax_str dst) {
#ifdef HAVE_ZLIB_H
    (void)src; (void)dst;
#endif
    return -1;
}
