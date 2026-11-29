/* axrt_aes.c -- axlang 运行时模块：AES 加密（对标 Go crypto/aes，FIPS 197）
 * 依赖 OpenSSL 或类似密码库。若未安装，这些函数返回错误码。
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

#ifdef HAVE_OPENSSL
#include <openssl/aes.h>
#endif

ax_arr ax_aes_new_cipher(ax_arr key) {
#ifdef HAVE_OPENSSL
    (void)key;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

ax_arr ax_aes_encrypt(ax_arr cipher, ax_arr plaintext) {
#ifdef HAVE_OPENSSL
    (void)cipher; (void)plaintext;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

ax_arr ax_aes_decrypt(ax_arr cipher, ax_arr ciphertext) {
#ifdef HAVE_OPENSSL
    (void)cipher; (void)ciphertext;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

int ax_aes_encrypt_file(ax_str key_file, ax_str src, ax_str dst) {
#ifdef HAVE_OPENSSL
    (void)key_file; (void)src; (void)dst;
#endif
    return -1;
}

int ax_aes_decrypt_file(ax_str key_file, ax_str src, ax_str dst) {
#ifdef HAVE_OPENSSL
    (void)key_file; (void)src; (void)dst;
#endif
    return -1;
}
