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
    uLongf dest_len = compressBound((uLong)data.len);
    uint8_t* dest = (uint8_t*)ax_alloc((int64_t)dest_len);
    int ret = compress2(dest, &dest_len, (const Bytef*)data.data, (uLong)data.len, Z_DEFAULT_COMPRESSION);
    if (ret != Z_OK) {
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

ax_arr ax_zlib_decompress(ax_arr data) {
#ifdef HAVE_ZLIB_H
    uLongf dest_len = (uLong)(data.len * 10 + 4096);
    uint8_t* dest = (uint8_t*)ax_alloc((int64_t)dest_len);
    int ret = uncompress(dest, &dest_len, (const Bytef*)data.data, (uLong)data.len);
    if (ret != Z_OK) {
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

ax_arr ax_zlib_compress_level(ax_arr data, int level) {
#ifdef HAVE_ZLIB_H
    uLongf dest_len = compressBound((uLong)data.len);
    uint8_t* dest = (uint8_t*)ax_alloc((int64_t)dest_len);
    int ret = compress2(dest, &dest_len, (const Bytef*)data.data, (uLong)data.len, (int)level);
    if (ret != Z_OK) {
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
    (void)data; (void)level;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}

/* zlib 压缩文件：读取源文件，zlib 压缩，写入目标文件 */
int ax_zlib_compress_file(ax_str src, ax_str dst) {
#ifdef HAVE_ZLIB_H
    ax_file* f = ax_file_open(src);
    if (!f) return -1;
    ax_str content;
    if (ax_file_read_all(f, &content) != 0) {
        ax_file_close(f);
        return -1;
    }
    ax_file_close(f);

    uLongf dest_len = compressBound((uLong)ax_str_len(content));
    uint8_t* dest = (uint8_t*)ax_alloc((int64_t)dest_len);
    int ret = compress2(dest, &dest_len, ax_str_data(content), (uLong)ax_str_len(content), Z_DEFAULT_COMPRESSION);
    ax_free((void*)ax_str_data(content));
    if (ret != Z_OK) {
        ax_free(dest);
        return -1;
    }

    ax_file* out = ax_file_create(dst);
    if (!out) {
        ax_free(dest);
        return -1;
    }
    ax_str out_str = ax_str_from_bytes(dest, (int64_t)dest_len);
    int64_t written = ax_file_write(out, out_str);
    ax_file_close(out);
    ax_free((void*)ax_str_data(out_str));
    ax_free(dest);

    return written < 0 ? -1 : 0;
#else
    (void)src; (void)dst;
    return -1;
#endif
}

/* zlib 解压文件：读取源文件，zlib 解压，写入目标文件 */
int ax_zlib_decompress_file(ax_str src, ax_str dst) {
#ifdef HAVE_ZLIB_H
    ax_file* f = ax_file_open(src);
    if (!f) return -1;
    ax_str content;
    if (ax_file_read_all(f, &content) != 0) {
        ax_file_close(f);
        return -1;
    }
    ax_file_close(f);

    uLongf dest_len = (uLong)(ax_str_len(content) * 10 + 4096);
    uint8_t* dest = (uint8_t*)ax_alloc((int64_t)dest_len);
    int ret = uncompress(dest, &dest_len, ax_str_data(content), (uLong)ax_str_len(content));
    ax_free((void*)ax_str_data(content));
    if (ret != Z_OK) {
        ax_free(dest);
        return -1;
    }

    ax_file* out = ax_file_create(dst);
    if (!out) {
        ax_free(dest);
        return -1;
    }
    ax_str out_str = ax_str_from_bytes(dest, (int64_t)dest_len);
    int64_t written = ax_file_write(out, out_str);
    ax_file_close(out);
    ax_free((void*)ax_str_data(out_str));
    ax_free(dest);

    return written < 0 ? -1 : 0;
#else
    (void)src; (void)dst;
    return -1;
#endif
}
