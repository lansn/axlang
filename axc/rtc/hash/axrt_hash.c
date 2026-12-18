/* axrt_hash.c -- axlang 运行时模块：hash 校验和（对标 Go hash/adler32/crc32/crc64/fnv）
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

/* ================================================================
 * Adler-32（RFC 1950）
 * ================================================================ */
#define ADLER_BASE 65521u

static uint32_t adler32_compute(const uint8_t* data, int64_t len) {
    uint32_t a = 1, b = 0;
    for (int64_t i = 0; i < len; i++) {
        a = (a + data[i]) % ADLER_BASE;
        b = (b + a) % ADLER_BASE;
    }
    return (b << 16) | a;
}

int ax_hash_adler32(ax_arr data) {
    const uint8_t* p = (const uint8_t*)data.data;
    int64_t len = data.len;
    return (int)adler32_compute(p, len);
}

int ax_hash_adler32_update(int old, ax_arr data) {
    const uint8_t* p = (const uint8_t*)data.data;
    int64_t len = data.len;
    uint32_t a = (uint32_t)(old & 0xFFFFu);
    uint32_t b = (uint32_t)((old >> 16) & 0xFFFFu);
    for (int64_t i = 0; i < len; i++) {
        a = (a + p[i]) % ADLER_BASE;
        b = (b + a) % ADLER_BASE;
    }
    return (int)((b << 16) | a);
}

/* ================================================================
 * CRC-32（ISO 3309，多项式 0xEDB88320 反转形式）
 * ================================================================ */
static uint32_t crc32_table[256];
static int crc32_table_init = 0;

static void crc32_init_table(void) {
    for (uint32_t i = 0; i < 256; i++) {
        uint32_t c = i;
        for (int j = 0; j < 8; j++) {
            if (c & 1) c = 0xEDB88320u ^ (c >> 1);
            else c = c >> 1;
        }
        crc32_table[i] = c;
    }
    crc32_table_init = 1;
}

static uint32_t crc32_compute(uint32_t crc, const uint8_t* data, int64_t len) {
    if (!crc32_table_init) crc32_init_table();
    crc = crc ^ 0xFFFFFFFFu;
    for (int64_t i = 0; i < len; i++) {
        crc = crc32_table[(crc ^ data[i]) & 0xFFu] ^ (crc >> 8);
    }
    return crc ^ 0xFFFFFFFFu;
}

int ax_hash_crc32(ax_arr data) {
    const uint8_t* p = (const uint8_t*)data.data;
    return (int)crc32_compute(0, p, data.len);
}

int ax_hash_crc32_update(int old, ax_arr data) {
    const uint8_t* p = (const uint8_t*)data.data;
    return (int)crc32_compute((uint32_t)old, p, data.len);
}

/* ================================================================
 * CRC-64（ECMA-182，多项式 0xC96C5795D7870F42 反转形式）
 * ================================================================ */
static uint64_t crc64_table[256];
static int crc64_table_init = 0;

static void crc64_init_table(void) {
    for (uint64_t i = 0; i < 256; i++) {
        uint64_t c = i;
        for (int j = 0; j < 8; j++) {
            if (c & 1) c = 0xC96C5795D7870F42ULL ^ (c >> 1);
            else c = c >> 1;
        }
        crc64_table[i] = c;
    }
    crc64_table_init = 1;
}

static uint64_t crc64_compute(uint64_t crc, const uint8_t* data, int64_t len) {
    if (!crc64_table_init) crc64_init_table();
    crc = crc ^ 0xFFFFFFFFFFFFFFFFULL;
    for (int64_t i = 0; i < len; i++) {
        crc = crc64_table[(crc ^ data[i]) & 0xFFu] ^ (crc >> 8);
    }
    return crc ^ 0xFFFFFFFFFFFFFFFFULL;
}

int ax_hash_crc64(ax_arr data) {
    const uint8_t* p = (const uint8_t*)data.data;
    return (int)crc64_compute(0, p, data.len);
}

int ax_hash_crc64_update(int old, ax_arr data) {
    const uint8_t* p = (const uint8_t*)data.data;
    return (int)crc64_compute((uint64_t)old, p, data.len);
}

/* ================================================================
 * FNV-1a 32 位 / 64 位哈希（Go hash/fnv）
 * ================================================================ */
#define FNV32_PRIME 16777619u
#define FNV32_OFFSET 2166136261u
#define FNV64_PRIME 1099511628211ULL
#define FNV64_OFFSET 14695981039346656037ULL

int ax_hash_fnv32(ax_arr data) {
    const uint8_t* p = (const uint8_t*)data.data;
    uint32_t h = FNV32_OFFSET;
    for (int64_t i = 0; i < data.len; i++) {
        h ^= p[i];
        h *= FNV32_PRIME;
    }
    return (int)h;
}

int ax_hash_fnv32_string(ax_str s) {
    uint32_t h = FNV32_OFFSET;
    for (int64_t i = 0; i < ax_str_len(s); i++) {
        h ^= ax_str_data(s)[i];
        h *= FNV32_PRIME;
    }
    return (int)h;
}

int ax_hash_fnv64(ax_arr data) {
    const uint8_t* p = (const uint8_t*)data.data;
    uint64_t h = FNV64_OFFSET;
    for (int64_t i = 0; i < data.len; i++) {
        h ^= p[i];
        h *= FNV64_PRIME;
    }
    return (int)h;
}

int ax_hash_fnv64_string(ax_str s) {
    uint64_t h = FNV64_OFFSET;
    for (int64_t i = 0; i < ax_str_len(s); i++) {
        h ^= ax_str_data(s)[i];
        h *= FNV64_PRIME;
    }
    return (int)h;
}
