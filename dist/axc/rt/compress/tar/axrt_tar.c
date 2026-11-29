/* axrt_tar.c -- axlang 运行时模块：TAR 归档读写（对标 Go archive/tar）
 * TAR 格式是未压缩的归档格式，常与 gzip 配合使用（.tar.gz）。
 * 当前为 stub 实现。
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

ax_arr ax_tar_read(ax_file* f) {
    (void)f;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

int ax_tar_write(ax_file* f, ax_str header, ax_arr data) {
    (void)f; (void)header; (void)data;
    return 0; /* 写入失败：未实现 */
}
