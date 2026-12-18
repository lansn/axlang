/* axrt_tar.c -- axlang 运行时模块：TAR 归档读写（对标 Go archive/tar）
 * TAR 格式是未压缩的归档格式，纯标准 C11 实现，无外部依赖。
 * 每条记录：512 字节头块 + 文件数据（填充到 512 字节倍数），
 * 文件末尾由两个 512 字节零块标记。
 */
#include "axrt.h"
#include "axrt_internal.h"
#include <string.h>

#define TAR_BLOCK_SIZE 512

/* 解析 TAR 头块中的八进制数字字段（空格或 NUL 结尾） */
static int tar_parse_octal(const char* field, int len, int64_t* out) {
    char buf[16];
    int i;
    int64_t val = 0;
    int started = 0;
    if (len > (int)sizeof(buf) - 1) len = (int)sizeof(buf) - 1;
    memcpy(buf, field, (size_t)len);
    buf[len] = '\0';
    for (i = 0; i < len; i++) {
        char c = buf[i];
        if (c == ' ' || c == '\0') continue;
        if (c >= '0' && c <= '7') {
            started = 1;
            val = val * 8 + (int64_t)(c - '0');
        } else {
            break;
        }
    }
    if (!started) return 0;
    *out = val;
    return 1;
}

/* tar_read: 从 TAR 文件中读取下一条记录的内容。
 * 返回文件数据字节数组；文件结束或失败时返回空数组。 */
ax_arr ax_tar_read(ax_file* f) {
    if (!f || !f->fp) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }

    char header[TAR_BLOCK_SIZE];
    size_t rd = fread(header, 1, TAR_BLOCK_SIZE, f->fp);
    if (rd < TAR_BLOCK_SIZE) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }

    /* 检查是否为两个连续零块（TAR 结束标记） */
    int all_zero = 1;
    for (int i = 0; i < TAR_BLOCK_SIZE; i++) {
        if (header[i] != 0) { all_zero = 0; break; }
    }
    if (all_zero) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }

    /* 解析文件大小（头块字节 124-135，八进制 ASCII） */
    int64_t file_size = 0;
    tar_parse_octal(header + 124, 12, &file_size);

    /* 读取文件数据 */
    int64_t alloc_size = file_size > 0 ? file_size : 1;
    uint8_t* buf = (uint8_t*)ax_alloc(alloc_size);
    size_t data_rd = fread(buf, 1, (size_t)file_size, f->fp);

    /* 跳过填充到 512 字节倍数 */
    int64_t pad = (TAR_BLOCK_SIZE - (file_size % TAR_BLOCK_SIZE)) % TAR_BLOCK_SIZE;
    if (pad > 0) {
        char skip[TAR_BLOCK_SIZE];
        memset(skip, 0, sizeof(skip));
        while (pad > 0) {
            size_t to_skip = (pad > TAR_BLOCK_SIZE) ? TAR_BLOCK_SIZE : (size_t)pad;
            fread(skip, 1, to_skip, f->fp);
            pad -= (int64_t)to_skip;
        }
    }

    ax_arr out;
    out.data = buf;
    out.len = (int64_t)data_rd;
    out.cap = alloc_size;
    return out;
}

/* tar_write: 向 TAR 文件写入一条记录。
 * header_str 为文件名，data 为文件内容。成功返回 1，失败返回 0。 */
int ax_tar_write(ax_file* f, ax_str header_str, ax_arr data) {
    if (!f || !f->fp) return 0;

    char header[TAR_BLOCK_SIZE];
    memset(header, 0, TAR_BLOCK_SIZE);

    /* 文件名（前 100 字节） */
    int name_len = (int)ax_str_len(header_str);
    if (name_len > 100) name_len = 100;
    memcpy(header, ax_str_data(header_str), (size_t)name_len);

    /* 文件模式：0644（八进制 ASCII） */
    memcpy(header + 100, "0000644\0", 8);

    /* 用户 ID / 组 ID：0 */
    memset(header + 108, '0', 8);
    header[116] = '\0';
    memset(header + 116, '0', 8);
    header[124] = '\0';

    /* 文件大小（八进制 ASCII，字节 124-135，共 12 字节：11 位数字 + NUL） */
    {
        char size_buf[12];
        int64_t size = data.len > 0 ? data.len : 0;
        for (int i = 10; i >= 0; i--) {
            size_buf[i] = (char)('0' + (int)(size & 7));
            size >>= 3;
        }
        size_buf[11] = '\0';
        memcpy(header + 124, size_buf, 11);
    }

    /* 修改时间：0 */
    memset(header + 136, '0', 12);

    /* 校验和字段先填空格（8 字节） */
    memset(header + 148, ' ', 8);

    /* 链接标志：普通文件 '0' */
    header[156] = '0';

    /* USTAR 魔数（字节 257-262）和版本（263-264） */
    memcpy(header + 257, "ustar\0", 6);
    memcpy(header + 263, "00", 2);

    /* 计算校验和 */
    unsigned int checksum = 0;
    for (int i = 0; i < TAR_BLOCK_SIZE; i++) {
        checksum += (unsigned char)header[i];
    }
    /* 校验和写为 6 位八进制 + 空格 + NUL */
    {
        char chk_buf[8];
        unsigned int cs = checksum;
        for (int i = 6; i >= 0; i--) {
            chk_buf[i] = (char)('0' + (int)(cs & 7u));
            cs >>= 3;
        }
        chk_buf[7] = ' ';
        memcpy(header + 148, chk_buf, 8);
    }

    /* 写入头块 */
    if (fwrite(header, 1, TAR_BLOCK_SIZE, f->fp) != TAR_BLOCK_SIZE) return 0;

    /* 写入文件数据 */
    if (data.len > 0 && data.data != NULL) {
        if (fwrite(data.data, 1, (size_t)data.len, f->fp) != (size_t)data.len) return 0;
    }

    /* 填充到 512 字节倍数 */
    int64_t pad = (TAR_BLOCK_SIZE - (data.len % TAR_BLOCK_SIZE)) % TAR_BLOCK_SIZE;
    if (pad > 0) {
        char zeros[TAR_BLOCK_SIZE];
        memset(zeros, 0, sizeof(zeros));
        while (pad > 0) {
            size_t to_write = (pad > TAR_BLOCK_SIZE) ? TAR_BLOCK_SIZE : (size_t)pad;
            fwrite(zeros, 1, to_write, f->fp);
            pad -= (int64_t)to_write;
        }
    }

    return 1; /* 成功 */
}
