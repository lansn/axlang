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
 * 返回 int[]（int64_t 数组，每个元素存一个字节值 0-255），
 * 与 ax 层 int[] 类型对齐（int=int64_t，元素大小 8 字节）。
 * 文件结束或失败时返回空数组。 */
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

    /* 读取原始字节到临时缓冲 */
    int64_t alloc_count = file_size > 0 ? file_size : 1;
    uint8_t* tmp = (uint8_t*)ax_alloc(alloc_count);
    size_t data_rd = fread(tmp, 1, (size_t)file_size, f->fp);

    /* 转换为 int64_t 数组：每个字节存为一个 int64 元素 */
    int64_t* buf = (int64_t*)ax_alloc(alloc_count * sizeof(int64_t));
    for (size_t i = 0; i < data_rd; i++) {
        buf[i] = (int64_t)tmp[i];
    }
    ax_free(tmp);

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
    out.len = (int64_t)data_rd;   /* int64 元素个数 = 字节数 */
    out.cap = alloc_count;
    return out;
}

/* tar_write: 向 TAR 文件写入一条记录。
 * header_str 为文件名，data 为 int[]（int64_t 数组，每个元素存一个字节值 0-255）。
 * 成功返回 1，失败返回 0。 */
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
    /* data.len 是 int64 元素个数，每个元素对应 1 字节数据 */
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

    /* 写入文件数据：从 int64_t 数组提取每个元素的低字节写入 */
    if (data.len > 0 && data.data != NULL) {
        int64_t* int_data = (int64_t*)data.data;
        for (int64_t i = 0; i < data.len; i++) {
            uint8_t byte = (uint8_t)(int_data[i] & 0xFF);
            if (fwrite(&byte, 1, 1, f->fp) != 1) return 0;
        }
    }

    /* 填充到 512 字节倍数（按字节数 data.len 计算） */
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
