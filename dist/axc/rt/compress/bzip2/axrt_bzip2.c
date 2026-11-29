/* axrt_bzip2.c -- axlang 运行时模块：bzip2 压缩（对标 Go compress/bzip2，libbzip2）
 * 依赖 libbzip2（libbz2）。若系统未安装 libbzip2，这些函数返回错误码。
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

#ifdef HAVE_BZLIB_H
#include <bzlib.h>
#endif

ax_arr ax_bzip2_compress(ax_arr data) {
#ifdef HAVE_BZLIB_H
    unsigned int dest_len = (unsigned int)(data.len * 2 + 64);
    char* dest = (char*)ax_alloc((int64_t)dest_len);
    int ret = BZ2_bzBuffToBuffCompress(dest, &dest_len, (const char*)data.data, (unsigned int)data.len, 9, 0, 30);
    if (ret != BZ_OK) {
        ax_free(dest);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    ax_arr out;
    out.data = dest;
    out.len = (int64_t)dest_len;
    out.cap = (int64_t)dest_len;
    return out;
#else
    (void)data;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}

ax_arr ax_bzip2_decompress(ax_arr data) {
#ifdef HAVE_BZLIB_H
    unsigned int dest_len = (unsigned int)(data.len * 10 + 4096);
    char* dest = (char*)ax_alloc((int64_t)dest_len);
    int ret = BZ2_bzBuffToBuffDecompress(dest, &dest_len, (const char*)data.data, (unsigned int)data.len, 0, 0);
    if (ret != BZ_OK) {
        ax_free(dest);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    ax_arr out;
    out.data = dest;
    out.len = (int64_t)dest_len;
    out.cap = (int64_t)dest_len;
    return out;
#else
    (void)data;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}
