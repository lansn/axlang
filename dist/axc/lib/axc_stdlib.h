#ifndef AXC_STDLIB_H
#define AXC_STDLIB_H

/* axc_stdlib.h -- axlang 标准库 C 接口头文件
 *
 * 声明所有 ax_std_* 前缀的标准库 C 接口函数。
 * 底层仍依赖 axrt.h / axrt.c 提供的 C 运行时原语。
 * 纯标准 C11，不使用任何 GNU/Clang 扩展。
 */

#include "axrt.h"

/* AX_S(s)：从 C 字符串字面量创建 ax_str（不拥有缓冲，ax_str_free 空操作）。
 * 短串（≤15 字节）走 SSO 内嵌，长串指向静态常量区，不登记 owned 表。 */
#define AX_S(s) ax_str_make_lit((const uint8_t*)(s), (int64_t)(sizeof(s) - 1))

/* ================================================================
 * sync 模块（对标 Go sync）
 * ax_std_* 函数由 axrt 原语包装
 * ================================================================ */

void ax_std_mutex_lock(void* m);
void ax_std_mutex_unlock(void* m);
void ax_std_rwmutex_lock(void* rw);
void ax_std_rwmutex_unlock(void* rw);
void ax_std_rwmutex_rlock(void* rw);
void ax_std_rwmutex_runlock(void* rw);
void ax_std_waitgroup_add(void* wg, int64_t delta);
void ax_std_waitgroup_done(void* wg);
void ax_std_waitgroup_wait(void* wg);
void ax_std_once_do(void* o);
void ax_std_semaphore_init(void* s, int64_t initial_count);
void ax_std_semaphore_acquire(void* s);
int ax_std_semaphore_try_acquire(void* s);
void ax_std_semaphore_release(void* s);

/* 通道（P2-1）：元素为 int64，cap=0 为无缓冲 rendezvous */
void ax_std_channel_init(void* ch, int64_t cap);
int ax_std_channel_send(void* ch, int64_t v);
int ax_std_channel_try_send(void* ch, int64_t v);
int64_t ax_std_channel_receive(void* ch);
int ax_std_channel_try_receive(void* ch, int64_t* out);
void ax_std_channel_close(void* ch);
int ax_std_channel_closed(void* ch);
int64_t ax_std_channel_len(void* ch);
int64_t ax_std_channel_cap(void* ch);

/* ================================================================
 * atomic 模块（对标 Go sync/atomic）
 * ================================================================ */

int64_t ax_std_atomic_add_int(void* addr, int64_t delta);
int64_t ax_std_atomic_load_int(void* addr);
void ax_std_atomic_store_int(void* addr, int64_t val);
int ax_std_atomic_compare_and_swap_int(void* addr, int64_t old, int64_t new);

/* 内存序扩展（A6）：order 为 C11 memory_order 枚举值，非法值归一化 seq_cst */
int64_t ax_std_atomic_add_ord_int(void* addr, int64_t delta, int order);
int64_t ax_std_atomic_load_ord_int(void* addr, int order);
void ax_std_atomic_store_ord_int(void* addr, int64_t val, int order);
int ax_std_atomic_compare_and_swap_ord_int(void* addr, int64_t old, int64_t new, int order);

/* ================================================================
 * string 模块（对标 Go strings / C string.h / C ctype.h）
 * ================================================================ */

int ax_std_string_compare(ax_str a, ax_str b);
int ax_std_string_contains(ax_str s, ax_str sub);
int64_t ax_std_string_index_of(ax_str s, ax_str sub);
int64_t ax_std_string_last_index_of(ax_str s, ax_str sub);
int64_t ax_std_string_count(ax_str s, ax_str substr);
ax_str ax_std_string_trim(ax_str s);
ax_str ax_std_string_to_upper(ax_str s);
ax_str ax_std_string_to_lower(ax_str s);
ax_str ax_std_string_repeat(ax_str s, int64_t n);
ax_str ax_std_string_replace(ax_str s, ax_str old, ax_str new);
int ax_std_string_starts_with(ax_str s, ax_str prefix);
int ax_std_string_ends_with(ax_str s, ax_str suffix);
int ax_std_string_is_digit(ax_str s);
int ax_std_string_is_alpha(ax_str s);
int ax_std_string_is_space(ax_str s);
int ax_std_string_is_lower(ax_str s);
int ax_std_string_is_upper(ax_str s);
int ax_std_string_is_alnum(ax_str s);

/* ================================================================
 * file 模块（对标 Go os / C stdio/stdlib）
 * ================================================================ */

ax_file ax_std_file_open(ax_str path);
ax_file ax_std_file_create(ax_str path);
ax_file ax_std_file_append(ax_str path);
int ax_std_file_remove(ax_str path);
int ax_std_file_rename(ax_str old_path, ax_str new_path);
int ax_std_file_exists(ax_str path);
int ax_std_file_mkdir(ax_str path);
int ax_std_file_is_dir(ax_str path);
int ax_std_file_is_file(ax_str path);
int64_t ax_std_file_size(ax_str path);
int64_t ax_std_file_modtime(ax_str path);
int ax_std_file_write_all(ax_str path, ax_str s);
int ax_std_file_chmod(ax_str path, int mode);
int ax_std_file_chtimes(ax_str path, int64_t atime, int64_t mtime);
ax_file ax_std_file_tempfile(ax_str dir, ax_str prefix);

/* File 实例方法 */
ax_str ax_std_file_read_all(ax_file f);
int64_t ax_std_file_write(ax_file f, ax_str s);
int64_t ax_std_file_write_line(ax_file f, ax_str s);
void ax_std_file_close(ax_file f);

/* ================================================================
 * slices 模块（对标 Go slices，ax_arr 形式）
 * ================================================================ */

int ax_std_slice_contains_int(ax_arr s, int64_t x);
int ax_std_slice_contains_string(ax_arr s, ax_str x);
int64_t ax_std_slice_index_int(ax_arr s, int64_t x);
int64_t ax_std_slice_index_string(ax_arr s, ax_str x);
void ax_std_slice_reverse_int(ax_arr* s);
void ax_std_slice_reverse_str(ax_arr* s);
ax_arr ax_std_slice_clone_int(ax_arr s);
ax_arr ax_std_slice_clone_str(ax_arr s);
void ax_std_slice_fill_int(ax_arr* s, int64_t v);
void ax_std_slice_fill_str(ax_arr* s, ax_str v);
void ax_std_slice_insert_int(ax_arr* s, int64_t i, int64_t v);
void ax_std_slice_insert_str(ax_arr* s, int64_t i, ax_str v);
void ax_std_slice_delete_range_int(ax_arr* s, int64_t i, int64_t j);
void ax_std_slice_delete_range_str(ax_arr* s, int64_t i, int64_t j);
int64_t ax_std_slice_min_int(ax_arr s);
int64_t ax_std_slice_max_int(ax_arr s);
int64_t ax_std_slice_sum_int(ax_arr s);
double ax_std_slice_min_float(ax_arr s);
double ax_std_slice_max_float(ax_arr s);
double ax_std_slice_sum_float(ax_arr s);

/* ================================================================
 * base64 模块（对标 Go encoding/base64，RFC 4648）
 * ================================================================ */

ax_str ax_base64_encode(ax_arr input);
ax_arr ax_base64_decode(ax_str input);

/* ================================================================
 * hex 模块（对标 Go encoding/hex，小写十六进制）
 * ================================================================ */

ax_str ax_hex_encode(ax_arr input);
ax_arr ax_hex_decode(ax_str input);

/* ================================================================
 * crypto/md5 模块（对标 Go crypto/md5，RFC 1321，摘要 16 字节）
 * ================================================================ */

ax_arr ax_md5_sum(ax_arr data);
ax_arr ax_md5_sum_string(ax_str s);
ax_arr ax_md5_sum_file(ax_str path);

/* ================================================================
 * crypto/sha1 模块（对标 Go crypto/sha1，RFC 3174，摘要 20 字节）
 * ================================================================ */

ax_arr ax_sha1_sum(ax_arr data);
ax_arr ax_sha1_sum_string(ax_str s);
ax_arr ax_sha1_sum_file(ax_str path);

/* ================================================================
 * crypto/sha256 模块（对标 Go crypto/sha256，FIPS 180-4，摘要 32 字节）
 * ================================================================ */

ax_arr ax_sha256_sum(ax_arr data);
ax_arr ax_sha256_sum_string(ax_str s);
ax_arr ax_sha256_sum_file(ax_str path);

/* ================================================================
 * env 模块（对标 Go os 环境变量增值功能）
 * ================================================================ */

ax_str ax_std_env_expand(ax_str s);
int ax_std_env_clearenv(void);
int ax_std_env_exists(ax_str key);
ax_arr ax_std_env_all(void);

/* ================================================================
 * hash 模块（对标 Go hash/adler32/crc32/crc64/fnv）
 * ================================================================ */

int ax_hash_adler32(ax_arr data);
int ax_hash_adler32_update(int old, ax_arr data);
int ax_hash_crc32(ax_arr data);
int ax_hash_crc32_update(int old, ax_arr data);
int ax_hash_fnv32(ax_arr data);
int ax_hash_fnv32_string(ax_str s);

/* ================================================================
 * log 模块（对标 Go log）
 * ================================================================ */

void ax_log_print(ax_str s);
void ax_log_println(ax_str s);
void ax_log_printf(ax_str format, ax_str s);
void ax_log_fatal(ax_str s);
void ax_log_fatalf(ax_str format, ax_str s);
void ax_log_panic(ax_str s);
void ax_log_panicf(ax_str format, ax_str s);
void ax_log_set_prefix(ax_str prefix);
void ax_log_set_flags(int flags);
void ax_log_set_output(ax_str path);

/* ================================================================
 * unicode.utf8 子模块（对标 Go unicode/utf8，C ctype.h）
 * ================================================================ */

int ax_utf8_valid(ax_str s);
int ax_utf8_rune_count(ax_str s);
int ax_utf8_decode_rune(ax_str s, int start);
int ax_utf8_rune_start(ax_str s, int i);
ax_str ax_utf8_encode_rune(int rune);
int ax_utf8_rune_len(int rune);
int ax_utf8_is_digit(int c);
int ax_utf8_is_alpha(int c);
int ax_utf8_is_space(int c);
int ax_utf8_is_lower(int c);
int ax_utf8_is_upper(int c);
int ax_utf8_is_alnum(int c);
int ax_utf8_to_upper(int c);
int ax_utf8_to_lower(int c);

/* ================================================================
 * unicode.utf16 子模块（对标 Go unicode/utf16）
 * ================================================================ */

ax_arr ax_utf16_encode(ax_str s);
ax_str ax_utf16_decode(ax_arr s);
int ax_utf16_rune_count(ax_str s);

/* ================================================================
 * signal 模块（对标 Go os/signal，C signal.h）
 * ================================================================ */

int ax_signal_signal(int signum, int handler);
int ax_signal_ignore(int signum);
int ax_signal_reset(int signum);
int ax_signal_raise(int signum);
int ax_signal_kill(int pid, int signum);
int ax_signal_sigprocmask(int how, ax_arr set, ax_arr old_set);

/* ================================================================
 * regexp 模块（纯 ax 正则引擎，UTF-8 线性辅助原语）
 * 旧 POSIX 包装保留声明以兼容既有链接目标，新 ax 层不再调用
 * ================================================================ */

ax_arr ax_regexp_compile(ax_str pattern);
int ax_regexp_match(ax_arr re, ax_str s);
int ax_regexp_find(ax_arr re, ax_str s);
ax_arr ax_regexp_find_index(ax_arr re, ax_str s);
ax_str ax_regexp_replace(ax_arr re, ax_str s, ax_str replacement);
ax_arr ax_regexp_split(ax_arr re, ax_str s);
void ax_regexp_free(ax_arr re);

/* 纯 ax 正则引擎的 UTF-8 线性辅助（跨平台，axrt_regexp.c） */
ax_arr ax_regexp_utf8_codepoints(ax_str s);
ax_arr ax_regexp_utf8_offsets(ax_str s);
ax_str ax_regexp_slice_bytes(ax_str s, int64_t from, int64_t to);

/* ================================================================
 * compress.gzip 子模块（对标 Go compress/gzip，RFC 1952，zlib）
 * ================================================================ */

ax_arr ax_gzip_compress(ax_arr data);
ax_arr ax_gzip_decompress(ax_arr data);
int ax_gzip_compress_file(ax_str src, ax_str dst);
int ax_gzip_decompress_file(ax_str src, ax_str dst);

/* ================================================================
 * compress.zlib 子模块（对标 Go compress/zlib，RFC 1950，zlib）
 * ================================================================ */

ax_arr ax_zlib_compress(ax_arr data);
ax_arr ax_zlib_decompress(ax_arr data);
ax_arr ax_zlib_compress_level(ax_arr data, int level);
int ax_zlib_compress_file(ax_str src, ax_str dst);
int ax_zlib_decompress_file(ax_str src, ax_str dst);

/* ================================================================
 * compress.bzip2 子模块（对标 Go compress/bzip2，libbzip2）
 * ================================================================ */

ax_arr ax_bzip2_compress(ax_arr data);
ax_arr ax_bzip2_decompress(ax_arr data);

/* ================================================================
 * compress.flate 子模块（对标 Go compress/flate，zlib，RFC 1951）
 * ================================================================ */

ax_arr ax_flate_compress(ax_arr data);
ax_arr ax_flate_decompress(ax_arr data);

/* ================================================================
 * compress.zip 子模块（对标 Go archive/zip，ZIP 归档格式）
 * ================================================================ */

int ax_zip_open(ax_str path);
ax_arr ax_zip_read(int z, ax_str name);
void ax_zip_close(int z);

/* ================================================================
 * compress.tar 子模块（对标 Go archive/tar，TAR 归档格式）
 * ================================================================ */

ax_arr ax_tar_read(ax_file* f);
int ax_tar_write(ax_file* f, ax_str header, ax_arr data);

/* ================================================================
 * crypto.aes 子模块（对标 Go crypto/aes，FIPS 197）
 * ================================================================ */

ax_arr ax_aes_new_cipher(ax_arr key);
ax_arr ax_aes_encrypt(ax_arr cipher, ax_arr plaintext);
ax_arr ax_aes_decrypt(ax_arr cipher, ax_arr ciphertext);
int ax_aes_encrypt_file(ax_str key_file, ax_str src, ax_str dst);
int ax_aes_decrypt_file(ax_str key_file, ax_str src, ax_str dst);

/* ================================================================
 * crypto.hmac 子模块（对标 Go crypto/hmac，FIPS 198-1）
 * ================================================================ */

ax_arr ax_hmac_new(ax_arr key, int hash_type);
ax_arr ax_hmac_sum(ax_arr mac, ax_arr data);
ax_arr ax_hmac_sum_string(ax_arr key, int hash_type, ax_str data);
ax_arr ax_hmac_sum_file(ax_arr key, int hash_type, ax_str path);

/* ================================================================
 * encoding.base32 子模块（对标 Go encoding/base32，RFC 4648）
 * ================================================================ */

ax_str ax_std_encoding_base32_encode(ax_arr input);
ax_arr ax_std_encoding_base32_decode(ax_str input);

/* ================================================================
 * math.cmp 子模块（对标 Go cmp，有序值比较）
 * ================================================================ */

int ax_std_math_cmp_compare(ax_box* a, ax_box* b);
int ax_std_math_cmp_less(ax_box* a, ax_box* b);

/* ================================================================
 * path 模块（对标 Go path，斜杠分隔路径）
 * ================================================================ */

ax_str ax_std_path_join(ax_arr parts);
ax_str ax_std_path_dir(ax_str path);
ax_str ax_std_path_base(ax_str path);
ax_str ax_std_path_ext(ax_str path);
ax_str ax_std_path_clean(ax_str path);
int ax_std_path_is_abs(ax_str path);

/* ================================================================
 * locale 模块（对标 C <locale.h>）
 * ================================================================ */

ax_str ax_std_locale_setlocale(int category, ax_str locale);
ax_str ax_std_locale_localeconv(void);

/* ================================================================
 * encoding.xml 子模块 stub（对标 Go encoding/xml）
 * ================================================================ */

ax_str ax_std_encoding_xml_marshal(ax_box* v);
int ax_std_encoding_xml_unmarshal(ax_str s, ax_box** v);

/* ================================================================
 * os.exec 子模块 stub（对标 Go os/exec）
 * ================================================================ */

int ax_os_exec_command(ax_str name, ax_arr args);
int ax_os_exec_run(int cmd);
ax_str ax_os_exec_output(int cmd);

/* ================================================================
 * os.user 子模块 stub（对标 Go os/user）
 * ================================================================ */

ax_str ax_os_user_current();
ax_str ax_os_user_lookup(ax_str username);

/* ================================================================
 * iter 子模块 stub（对标 Go iter）
 * ================================================================ */

int ax_std_iter_seq(int f);
ax_arr ax_std_iter_rangeSeq(int start, int end);
ax_arr ax_std_iter_mapIter(ax_arr it, int f);
ax_arr ax_std_iter_filter(ax_arr it, int f);

/* ================================================================
 * net/socket 模块（对标 Go net）
 * ax_net_socket_* 原语由 axrt 运行时实现，在 std.net.socket 的 extern "C" 块中声明
 * ================================================================ */

#endif /* AXC_STDLIB_H */
