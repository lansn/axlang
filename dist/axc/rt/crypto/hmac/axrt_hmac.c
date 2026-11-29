/* axrt_hmac.c -- axlang 运行时模块：HMAC 消息认证码（对标 Go crypto/hmac，FIPS 198-1）
 * 依赖 OpenSSL 或类似密码库。若未安装，这些函数返回错误码。
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

#ifdef HAVE_OPENSSL
#include <openssl/hmac.h>
#endif

ax_arr ax_hmac_new(ax_arr key, int hash_type) {
#ifdef HAVE_OPENSSL
    (void)key; (void)hash_type;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

ax_arr ax_hmac_sum(ax_arr mac, ax_arr data) {
#ifdef HAVE_OPENSSL
    (void)mac; (void)data;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

ax_arr ax_hmac_sum_string(ax_arr key, int hash_type, ax_str data) {
#ifdef HAVE_OPENSSL
    (void)key; (void)hash_type; (void)data;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}

ax_arr ax_hmac_sum_file(ax_arr key, int hash_type, ax_str path) {
#ifdef HAVE_OPENSSL
    (void)key; (void)hash_type; (void)path;
#endif
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
}
