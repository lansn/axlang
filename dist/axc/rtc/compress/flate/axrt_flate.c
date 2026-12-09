/* axrt_flate.c -- axlang 运行时模块：DEFLATE 压缩（对标 Go compress/flate，RFC 1951）
 * 依赖 zlib（libz）。若系统未安装 zlib，这些函数返回错误码。
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"
#include <string.h>

#ifdef HAVE_ZLIB_H
#include <zlib.h>
#endif

/* 辅助：用 zlib raw deflate 压缩，返回分配的缓冲区及其长度。
   失败时返回 NULL，并置 *out_len 为 0。 */
static uint8_t* flate_deflate_raw(const uint8_t* in, int64_t in_len, int level, int64_t* out_len) {
#ifdef HAVE_ZLIB_H
    z_stream strm;
    int ret;
    unsigned char outbuf[4096];
    uint8_t* dest = NULL;
    int64_t dest_cap = 0;
    int64_t dest_len = 0;

    memset(&strm, 0, sizeof(strm));
    strm.zalloc = Z_NULL;
    strm.zfree = Z_NULL;
    strm.opaque = Z_NULL;
    ret = deflateInit2(&strm, level, Z_DEFLATED, -15, 8, Z_DEFAULT_STRATEGY);
    if (ret != Z_OK) return NULL;

    strm.next_in = (Bytef*)in;
    strm.avail_in = (uInt)in_len;

    do {
        if (dest_len + (int64_t)sizeof(outbuf) > dest_cap) {
            int64_t new_cap = dest_cap + (int64_t)sizeof(outbuf);
            uint8_t* nd = (uint8_t*)ax_alloc(new_cap);
            if (nd == NULL) { deflateEnd(&strm); ax_free(dest); *out_len = 0; return NULL; }
            if (dest_len > 0) memcpy(nd, dest, (size_t)dest_len);
            ax_free(dest);
            dest = nd;
            dest_cap = new_cap;
        }
        strm.next_out = outbuf;
        strm.avail_out = (uInt)sizeof(outbuf);
        ret = deflate(&strm, Z_FINISH);
        int64_t just_written = (int64_t)sizeof(outbuf) - (int64_t)strm.avail_out;
        if (just_written > 0) {
            memcpy(dest + dest_len, outbuf, (size_t)just_written);
            dest_len += just_written;
        }
    } while (ret == Z_OK);

    if (ret != Z_STREAM_END) {
        ax_free(dest);
        *out_len = 0;
        return NULL;
    }

    deflateEnd(&strm);

    *out_len = dest_len;
    return dest;
#else
    (void)in; (void)in_len; (void)level; (void)out_len;
    return NULL;
#endif
}

/* 辅助：用 zlib raw inflate 解压，返回分配的缓冲区及其长度。 */
static uint8_t* flate_inflate_raw(const uint8_t* in, int64_t in_len, int64_t* out_len) {
#ifdef HAVE_ZLIB_H
    z_stream strm;
    int ret;
    unsigned char outbuf[4096];
    uint8_t* dest = NULL;
    int64_t dest_cap = 0;
    int64_t dest_len = 0;

    memset(&strm, 0, sizeof(strm));
    strm.zalloc = Z_NULL;
    strm.zfree = Z_NULL;
    strm.opaque = Z_NULL;
    ret = inflateInit2(&strm, -15);
    if (ret != Z_OK) return NULL;

    strm.next_in = (Bytef*)in;
    strm.avail_in = (uInt)in_len;

    do {
        if (dest_len + (int64_t)sizeof(outbuf) > dest_cap) {
            int64_t new_cap = dest_cap + (int64_t)sizeof(outbuf);
            uint8_t* nd = (uint8_t*)ax_alloc(new_cap);
            if (nd == NULL) { inflateEnd(&strm); ax_free(dest); *out_len = 0; return NULL; }
            if (dest_len > 0) memcpy(nd, dest, (size_t)dest_len);
            ax_free(dest);
            dest = nd;
            dest_cap = new_cap;
        }
        strm.next_out = outbuf;
        strm.avail_out = (uInt)sizeof(outbuf);
        ret = inflate(&strm, Z_NO_FLUSH);
        int64_t just_written = (int64_t)sizeof(outbuf) - (int64_t)strm.avail_out;
        if (just_written > 0) {
            memcpy(dest + dest_len, outbuf, (size_t)just_written);
            dest_len += just_written;
        }
    } while (ret == Z_OK);

    if (ret != Z_STREAM_END) {
        ax_free(dest);
        *out_len = 0;
        return NULL;
    }

    inflateEnd(&strm);

    *out_len = dest_len;
    return dest;
#else
    (void)in; (void)in_len; (void)out_len;
    return NULL;
#endif
}

ax_arr ax_flate_compress(ax_arr data) {
#ifdef HAVE_ZLIB_H
    int64_t out_len = 0;
    uint8_t* dest = flate_deflate_raw(data.data, data.len, Z_DEFAULT_COMPRESSION, &out_len);
    if (dest == NULL) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    ax_arr out;
    out.data = dest;
    out.len = out_len;
    out.cap = out_len;
    return out;
#else
    (void)data;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}

ax_arr ax_flate_decompress(ax_arr data) {
#ifdef HAVE_ZLIB_H
    int64_t out_len = 0;
    uint8_t* dest = flate_inflate_raw(data.data, data.len, &out_len);
    if (dest == NULL) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    ax_arr out;
    out.data = dest;
    out.len = out_len;
    out.cap = out_len;
    return out;
#else
    (void)data;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}
