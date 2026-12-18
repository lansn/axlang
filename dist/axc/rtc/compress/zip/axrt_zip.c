/* axrt_zip.c -- axlang 运行时模块：ZIP 归档读取（对标 Go archive/zip）
 * 纯标准 C11 实现，无外部依赖。仅支持 STORED（未压缩，方式 0）条目；
 * DEFLATE（方式 8）条目因无 zlib 而不可解压，读取时返回空数组。
 * ZIP 结构：[本地文件头 + 文件名 + 数据]*N [中央目录文件头]*N [EOCD]
 */
#include "axrt.h"
#include "axrt_internal.h"
#include <string.h>

#define ZIP_MAX_ENTRIES 256
#define ZIP_NAME_MAX 256

/* ZIP 条目缓存 */
typedef struct {
    char name[ZIP_NAME_MAX];
    int  compression_method;
    int64_t uncompressed_size;
    int64_t local_header_offset;
} zip_entry_t;

static FILE* zip_fp = NULL;
static zip_entry_t zip_entries[ZIP_MAX_ENTRIES];
static int zip_entry_count = 0;

/* 读取小端序 16 位整数 */
static int zip_read_u16(FILE* fp, int pos, uint16_t* out) {
    unsigned char b[2];
    if (fseek(fp, (long)pos, SEEK_SET) != 0) return 0;
    if (fread(b, 1, 2, fp) != 2) return 0;
    *out = (uint16_t)b[0] | ((uint16_t)b[1] << 8);
    return 1;
}

/* 读取小端序 32 位整数 */
static int zip_read_u32(FILE* fp, int pos, uint32_t* out) {
    unsigned char b[4];
    if (fseek(fp, (long)pos, SEEK_SET) != 0) return 0;
    if (fread(b, 1, 4, fp) != 4) return 0;
    *out = (uint32_t)b[0] | ((uint32_t)b[1] << 8) |
           ((uint32_t)b[2] << 16) | ((uint32_t)b[3] << 24);
    return 1;
}

/* 比较 ax_str 与 C 字符串 */
static int zip_str_eq(ax_str s, const char* cstr) {
    size_t clen = strlen(cstr);
    if ((int64_t)clen != ax_str_len(s)) return 0;
    /* 直接取形参字段：SSO 内嵌串的 ax_str_data 按值传参返回栈帧地址，
     * 且 buf 不保证 NUL 结尾，故不能用 strcmp；按长度 memcmp 才正确。 */
    const uint8_t* d = ax_str_is_heap(s) ? s.heap
        : (const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf));
    return memcmp(d, cstr, clen) == 0;
}

/* 解析中央目录，填充 zip_entries */
static int zip_parse_central_directory(FILE* fp) {
    long file_size;
    if (fseek(fp, 0, SEEK_END) != 0) return 0;
    file_size = ftell(fp);
    if (file_size < 22) return 0;

    /* 从文件末尾向前搜索 EOCD 签名 0x06054b50 */
    unsigned char eocd[22];
    long eocd_pos = -1;
    for (long pos = file_size - 22; pos >= 0; pos--) {
        if (fseek(fp, pos, SEEK_SET) != 0) continue;
        if (fread(eocd, 1, 4, fp) != 4) continue;
        if (eocd[0] == 0x50 && eocd[1] == 0x4b && eocd[2] == 0x05 && eocd[3] == 0x06) {
            eocd_pos = pos;
            break;
        }
    }
    if (eocd_pos < 0) return 0;

    /* 回退到 EOCD 起始位置，完整读取 22 字节 EOCD（前面已读 4 字节签名，指针已前移） */
    if (fseek(fp, eocd_pos, SEEK_SET) != 0) return 0;
    if (fread(eocd, 1, 22, fp) != 22) return 0;

    uint16_t total_entries = (uint16_t)eocd[10] | ((uint16_t)eocd[11] << 8);
    uint32_t cd_size = (uint32_t)eocd[12] | ((uint32_t)eocd[13] << 8) |
                       ((uint32_t)eocd[14] << 16) | ((uint32_t)eocd[15] << 24);
    uint32_t cd_offset = (uint32_t)eocd[16] | ((uint32_t)eocd[17] << 8) |
                         ((uint32_t)eocd[18] << 16) | ((uint32_t)eocd[19] << 24);

    zip_entry_count = 0;

    if (fseek(fp, (long)cd_offset, SEEK_SET) != 0) return 0;

    for (uint16_t i = 0; i < total_entries && zip_entry_count < ZIP_MAX_ENTRIES; i++) {
        unsigned char cdfh[46];
        if (fread(cdfh, 1, 46, fp) != 46) break;
        if (cdfh[0] != 0x50 || cdfh[1] != 0x4b || cdfh[2] != 0x01 || cdfh[3] != 0x02) break;

        uint16_t name_len = cdfh[28] | (cdfh[29] << 8);
        uint16_t extra_len = cdfh[30] | (cdfh[31] << 8);
        uint16_t comment_len = cdfh[32] | (cdfh[33] << 8);
        uint32_t local_offset = (uint32_t)cdfh[42] | ((uint32_t)cdfh[43] << 8) |
                                ((uint32_t)cdfh[44] << 16) | ((uint32_t)cdfh[45] << 24);
        int compression_method = (int)(cdfh[10] | (cdfh[11] << 8));
        uint32_t uncomp_size = (uint32_t)cdfh[24] | ((uint32_t)cdfh[25] << 8) |
                               ((uint32_t)cdfh[26] << 16) | ((uint32_t)cdfh[27] << 24);

        char name[ZIP_NAME_MAX];
        int name_read = name_len < ZIP_NAME_MAX - 1 ? name_len : ZIP_NAME_MAX - 1;
        if (fread(name, 1, (size_t)name_read, fp) != name_read) break;
        name[name_read] = '\0';

        /* 跳过额外字段和注释 */
        long skip = (long)extra_len + (long)comment_len;
        while (skip > 0) {
            size_t chunk = skip > 4096 ? 4096 : (size_t)skip;
            char buf[4096];
            if (fread(buf, 1, chunk, fp) != chunk) break;
            skip -= (long)chunk;
        }

        zip_entry_t* e = &zip_entries[zip_entry_count];
        strncpy(e->name, name, ZIP_NAME_MAX - 1);
        e->name[ZIP_NAME_MAX - 1] = '\0';
        e->compression_method = compression_method;
        e->uncompressed_size = (int64_t)uncomp_size;
        e->local_header_offset = (int64_t)local_offset;
        zip_entry_count++;
    }

    return 1;
}

/* ax_zip_open: 打开 ZIP 文件并解析中央目录。成功返回 1，失败返回 0。 */
int ax_zip_open(ax_str path) {
    char name[1024];
    if (ax_str_len(path) >= 1023) return 0;
    memcpy(name, ax_str_data(path), (size_t)ax_str_len(path));
    name[ax_str_len(path)] = '\0';

    FILE* fp = fopen(name, "rb");
    if (!fp) return 0;

    if (!zip_parse_central_directory(fp)) {
        fclose(fp);
        return 0;
    }

    if (zip_fp) fclose(zip_fp);
    zip_fp = fp;
    return 1;
}

/* ax_zip_read: 读取 ZIP 归档中指定名称的文件内容。
 * 仅支持 STORED（方式 0）条目。失败返回空数组。 */
ax_arr ax_zip_read(int z, ax_str name) {
    (void)z;
    if (!zip_fp) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }

    /* 查找条目 */
    int found = -1;
    for (int i = 0; i < zip_entry_count; i++) {
        if (zip_str_eq(name, zip_entries[i].name)) {
            found = i;
            break;
        }
    }
    if (found < 0) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }

    zip_entry_t* e = &zip_entries[found];

    /* 仅支持 STORED（方式 0） */
    if (e->compression_method != 0) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }

    /* 读取本地文件头 */
    if (fseek(zip_fp, e->local_header_offset, SEEK_SET) != 0) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    unsigned char lfh[30];
    if (fread(lfh, 1, 30, zip_fp) != 30) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    if (lfh[0] != 0x50 || lfh[1] != 0x4b || lfh[2] != 0x03 || lfh[3] != 0x04) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }

    uint16_t lf_name_len = lfh[26] | (lfh[27] << 8);
    uint16_t lf_extra_len = lfh[28] | (lfh[29] << 8);

    /* 跳过文件名和额外字段 */
    if (fseek(zip_fp, (long)(lf_name_len + lf_extra_len), SEEK_CUR) != 0) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }

    /* 读取文件数据（STORED 方式，直接读取） */
    int64_t data_size = e->uncompressed_size;
    int64_t alloc_size = data_size > 0 ? data_size : 1;
    uint8_t* buf = (uint8_t*)ax_alloc(alloc_size);
    size_t data_rd = fread(buf, 1, (size_t)data_size, zip_fp);

    ax_arr out;
    out.data = buf;
    out.len = (int64_t)data_rd;
    out.cap = alloc_size;
    return out;
}

/* ax_zip_close: 关闭 ZIP 文件。 */
void ax_zip_close(int z) {
    (void)z;
    if (zip_fp) {
        fclose(zip_fp);
        zip_fp = NULL;
    }
    zip_entry_count = 0;
    memset(zip_entries, 0, sizeof(zip_entries));
}
