/* axrt_utf16.c -- axlang 运行时模块：UTF-16 编码处理（对标 Go unicode/utf16）
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

/* 解码一个 UTF-8 码点（复用 axrt_utf8.c 的逻辑，此处内联） */
static int u8_decode(const uint8_t* p, int64_t len, int32_t* cp) {
    if (len <= 0) { *cp = 0xFFFD; return 0; }
    uint8_t c = p[0];
    if (c < 0x80) { *cp = c; return 1; }
    if ((c & 0xE0) == 0xC0 && len >= 2) {
        *cp = ((int32_t)(c & 0x1F) << 6) | (p[1] & 0x3F);
        return 2;
    }
    if ((c & 0xF0) == 0xE0 && len >= 3) {
        *cp = ((int32_t)(c & 0x0F) << 12) |
              ((int32_t)(p[1] & 0x3F) << 6) |
              (int32_t)(p[2] & 0x3F);
        return 3;
    }
    if ((c & 0xF8) == 0xF0 && len >= 4) {
        *cp = ((int32_t)(c & 0x07) << 18) |
              ((int32_t)(p[1] & 0x3F) << 12) |
              ((int32_t)(p[2] & 0x3F) << 6) |
              (int32_t)(p[3] & 0x3F);
        return 4;
    }
    *cp = 0xFFFD;
    return 1;
}

/* 编码一个码点到 UTF-8，返回字节数 */
static int u8_encode(int32_t cp, uint8_t out[4]) {
    if (cp < 0 || cp > 0x10FFFF || (cp >= 0xD800 && cp <= 0xDFFF)) return 0;
    if (cp < 0x80) { out[0] = (uint8_t)cp; return 1; }
    if (cp < 0x800) {
        out[0] = (uint8_t)(0xC0 | (cp >> 6));
        out[1] = (uint8_t)(0x80 | (cp & 0x3F));
        return 2;
    }
    if (cp < 0x10000) {
        out[0] = (uint8_t)(0xE0 | (cp >> 12));
        out[1] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
        out[2] = (uint8_t)(0x80 | (cp & 0x3F));
        return 3;
    }
    out[0] = (uint8_t)(0xF0 | (cp >> 18));
    out[1] = (uint8_t)(0x80 | ((cp >> 12) & 0x3F));
    out[2] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
    out[3] = (uint8_t)(0x80 | (cp & 0x3F));
    return 4;
}

/* ================================================================ UTF-16 编码/解码 */

/* 将 UTF-8 字符串编码为 UTF-16 码单元数组（ax_arr，每个元素为 uint16_t 值） */
ax_arr ax_utf16_encode(ax_str s) {
    /* 先解码所有码点，再编码为 UTF-16 */
    int64_t max_units = ax_str_len(s) + 1; /* 最多每个字节一个码点，代理对需 2 个码单元 */
    uint16_t* units = (uint16_t*)ax_alloc(max_units * sizeof(uint16_t));
    int64_t n = 0;
    int64_t i = 0;
    while (i < ax_str_len(s)) {
        int32_t cp;
        int len = u8_decode(ax_str_data(s) + i, ax_str_len(s) - i, &cp);
        if (len == 0) break;
        if (cp > 0xFFFF) {
            /* 代理对 */
            cp -= 0x10000;
            units[n++] = (uint16_t)(0xD800 | (cp >> 10));
            units[n++] = (uint16_t)(0xDC00 | (cp & 0x3FF));
        } else {
            units[n++] = (uint16_t)cp;
        }
        i += len;
    }
    ax_arr r; r.len = n; r.cap = n; r.data = units;
    return r;
}

/* 将 UTF-16 码单元数组解码为 UTF-8 字符串 */
ax_str ax_utf16_decode(ax_arr s) {
    static uint8_t buf[8192];
    int64_t pos = 0;
    for (int64_t i = 0; i < s.len; i++) {
        uint16_t unit = ((uint16_t*)s.data)[i];
        int32_t cp;
        if (unit >= 0xD800 && unit <= 0xDBFF && i + 1 < s.len) {
            uint16_t next = ((uint16_t*)s.data)[i + 1];
            if (next >= 0xDC00 && next <= 0xDFFF) {
                cp = 0x10000 + ((int32_t)(unit & 0x3FF) << 10) + (int32_t)(next & 0x3FF);
                i++; /* 跳过低代理项 */
            } else {
                cp = 0xFFFD;
            }
        } else {
            cp = unit;
        }
        uint8_t out[4];
        int n = u8_encode(cp, out);
        if (n == 0) n = 1, out[0] = '?';
        if (pos + n > 8191) break;
        memcpy(buf + pos, out, (size_t)n);
        pos += n;
    }
    buf[pos] = 0;
    ax_str r = ax_str_from_bytes(buf, pos);
    return r;
}

/* 返回字符串编码为 UTF-16 后的码单元数量 */
int ax_utf16_rune_count(ax_str s) {
    int64_t count = 0, i = 0;
    while (i < ax_str_len(s)) {
        int32_t cp;
        int len = u8_decode(ax_str_data(s) + i, ax_str_len(s) - i, &cp);
        if (len == 0) break;
        if (cp > 0xFFFF) count += 2; /* 代理对 */
        else count += 1;
        i += len;
    }
    return (int)count;
}
