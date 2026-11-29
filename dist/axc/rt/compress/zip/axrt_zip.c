/* axrt_zip.c -- axlang 运行时模块：ZIP 归档读写（对标 Go archive/zip）
 * ZIP 格式基于 DEFLATE 压缩（RFC 1951）。当前为 stub 实现。
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

int ax_zip_open(ax_str path) {
    (void)path;
    return 0; /* 打开失败：未实现 */
}

ax_arr ax_zip_read(int z, ax_str name) {
    (void)z; (void)name;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

void ax_zip_close(int z) {
    (void)z;
    /* 空操作 */
}
