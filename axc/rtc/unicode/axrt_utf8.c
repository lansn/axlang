/* axrt_utf8.c -- axlang 运行时模块：UTF-8 编码处理（对标 Go unicode/utf8，C ctype.h）
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

/* 解码一个 UTF-8 码点，返回消耗的字节数；失败返回 0，cp 设为 U+FFFD */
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

/* 编码一个码点到 UTF-8，返回字节数；失败返回 0 */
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

/* ================================================================ UTF-8 验证与解码 */

int ax_utf8_valid(ax_str s) {
    int64_t i = 0;
    while (i < ax_str_len(s)) {
        int32_t cp;
        int n = u8_decode(ax_str_data(s) + i, ax_str_len(s) - i, &cp);
        if (n == 0) return 0;
        if (cp == 0xFFFD && n == 1 && (ax_str_data(s)[i] & 0x80)) return 0;
        i += n;
    }
    return 1;
}

int ax_utf8_rune_count(ax_str s) {
    int64_t count = 0, i = 0;
    while (i < ax_str_len(s)) {
        int32_t cp;
        int n = u8_decode(ax_str_data(s) + i, ax_str_len(s) - i, &cp);
        if (n == 0) break;
        count++;
        i += n;
    }
    return (int)count;
}

int ax_utf8_decode_rune(ax_str s, int start) {
    if (start < 0 || start >= ax_str_len(s)) return -1;
    int32_t cp;
    int n = u8_decode(ax_str_data(s) + start, ax_str_len(s) - start, &cp);
    if (n == 0) return -1;
    return (int)cp;
}

int ax_utf8_rune_start(ax_str s, int i) {
    if (i < 0 || i >= ax_str_len(s)) return 0;
    uint8_t c = ax_str_data(s)[i];
    /* 起始字节：不是 10xxxxxx 形式 */
    return (c & 0xC0) != 0x80 ? 1 : 0;
}

ax_str ax_utf8_encode_rune(int rune) {
    static uint8_t buf[4];
    int n = u8_encode((int32_t)rune, buf);
    if (n == 0) return ax_str_empty();
    ax_str r = ax_str_from_bytes(buf, n);
    return r;
}

int ax_utf8_rune_len(int rune) {
    uint8_t out[4];
    return u8_encode((int32_t)rune, out);
}

/* ================================================================ 单字符分类（仅 ASCII） */

int ax_utf8_is_digit(int c) {
    return (c >= '0' && c <= '9') ? 1 : 0;
}

int ax_utf8_is_alpha(int c) {
    return ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z')) ? 1 : 0;
}

int ax_utf8_is_space(int c) {
    return (c == ' ' || c == '\t' || c == '\n' || c == '\r' ||
            c == '\f' || c == '\v') ? 1 : 0;
}

int ax_utf8_is_lower(int c) {
    return (c >= 'a' && c <= 'z') ? 1 : 0;
}

int ax_utf8_is_upper(int c) {
    return (c >= 'A' && c <= 'Z') ? 1 : 0;
}

int ax_utf8_is_alnum(int c) {
    return ax_utf8_is_alpha(c) || ax_utf8_is_digit(c);
}

int ax_utf8_to_upper(int c) {
    if (c >= 'a' && c <= 'z') return c - 'a' + 'A';
    return c;
}

int ax_utf8_to_lower(int c) {
    if (c >= 'A' && c <= 'Z') return c - 'A' + 'a';
    return c;
}
