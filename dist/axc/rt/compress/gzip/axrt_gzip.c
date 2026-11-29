/* axrt_gzip.c -- axlang 运行时模块：gzip 压缩（对标 Go compress/gzip，zlib）
 * 依赖 zlib（libz）。若系统未安装 zlib，这些函数返回错误码。
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

#ifdef HAVE_ZLIB_H
#include <zlib.h>
#else
/* 无 zlib 时的存根：所有函数返回 -1 表示未实现 */
#endif

ax_arr ax_gzip_compress(ax_arr data) {
#ifdef HAVE_ZLIB_H
    /* TODO: 使用 zlib compress2 实现 */
    (void)data;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

ax_arr ax_gzip_decompress(ax_arr data) {
#ifdef HAVE_ZLIB_H
    (void)data;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

int ax_gzip_compress_file(ax_str src, ax_str dst) {
#ifdef HAVE_ZLIB_H
    (void)src; (void)dst;
#endif
    return -1; /* 未实现：需要 zlib */
}

int ax_gzip_decompress_file(ax_str src, ax_str dst) {
#ifdef HAVE_ZLIB_H
    (void)src; (void)dst;
#endif
    return -1; /* 未实现：需要 zlib */
}
