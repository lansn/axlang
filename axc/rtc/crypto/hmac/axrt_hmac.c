/* axrt_hmac.c -- axlang 运行时模块：HMAC 消息认证码（对标 Go crypto/hmac，FIPS 198-1）
 * 依赖 OpenSSL EVP/HMAC 接口。若未安装 OpenSSL，这些函数返回错误码/空数组。
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

#ifdef HAVE_OPENSSL
#include <openssl/evp.h>
#include <openssl/hmac.h>
#endif

/* HMAC 句柄：保存摘要算法和密钥字节，供 ax_hmac_sum 复用 */
typedef struct {
    const EVP_MD* md;
    int64_t key_len;
    unsigned char key[];
} hmac_handle_t;

static unsigned char* ax_arr_to_bytes(ax_arr arr, int64_t* out_len) {
    if (out_len) *out_len = arr.len;
    if (arr.len <= 0 || !arr.data) return NULL;
    unsigned char* buf = (unsigned char*)ax_alloc((size_t)arr.len);
    if (!buf) return NULL;
    const int64_t* src = (const int64_t*)arr.data;
    for (int64_t i = 0; i < arr.len; i++) {
        buf[i] = (unsigned char)(src[i] & 0xFF);
    }
    return buf;
}

static const EVP_MD* hash_type_to_md(int hash_type) {
    switch (hash_type) {
        case 0: return EVP_md5();
        case 1: return EVP_sha1();
        case 2: return EVP_sha256();
        case 3: return EVP_sha512();
        default: return NULL;
    }
}

ax_arr ax_hmac_new(ax_arr key, int hash_type) {
#ifdef HAVE_OPENSSL
    const EVP_MD* md = hash_type_to_md(hash_type);
    if (!md) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    int64_t klen = 0;
    unsigned char* kbuf = ax_arr_to_bytes(key, &klen);
    if (!kbuf) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    hmac_handle_t* h = (hmac_handle_t*)ax_alloc(sizeof(hmac_handle_t) + (size_t)klen);
    if (!h) {
        ax_free(kbuf);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    h->md = md;
    h->key_len = klen;
    memcpy(h->key, kbuf, (size_t)klen);
    ax_free(kbuf);
    ax_arr r; r.len = 1; r.cap = 1; r.data = (void*)h;
    return r;
#else
    (void)key; (void)hash_type;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}

ax_arr ax_hmac_sum(ax_arr mac, ax_arr data) {
#ifdef HAVE_OPENSSL
    if (mac.len != 1 || !mac.data || data.len == 0) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    hmac_handle_t* h = (hmac_handle_t*)mac.data;
    int64_t dlen = 0;
    unsigned char* in = ax_arr_to_bytes(data, &dlen);
    if (!in) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    unsigned char md[EVP_MAX_MD_SIZE];
    unsigned int md_len = 0;
    if (HMAC(h->md, h->key, (int)h->key_len, in, (size_t)dlen, md, &md_len) == NULL) {
        ax_free(in);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    ax_free(in);
    unsigned char* out = (unsigned char*)ax_alloc(md_len);
    if (!out) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    memcpy(out, md, md_len);
    ax_arr r; r.len = md_len; r.cap = md_len; r.data = (void*)out;
    return r;
#else
    (void)mac; (void)data;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}

ax_arr ax_hmac_sum_string(ax_arr key, int hash_type, ax_str data) {
#ifdef HAVE_OPENSSL
    const EVP_MD* md = hash_type_to_md(hash_type);
    if (!md || ax_str_len(data) == 0 || !ax_str_data(data)) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    int64_t klen = 0;
    unsigned char* kbuf = ax_arr_to_bytes(key, &klen);
    if (!kbuf) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    unsigned char md_out[EVP_MAX_MD_SIZE];
    unsigned int md_len = 0;
    if (HMAC(md, kbuf, (int)klen, (const unsigned char*)ax_str_data(data), (size_t)ax_str_len(data), md_out, &md_len) == NULL) {
        ax_free(kbuf);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    ax_free(kbuf);
    unsigned char* out = (unsigned char*)ax_alloc(md_len);
    if (!out) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    memcpy(out, md_out, md_len);
    ax_arr r; r.len = md_len; r.cap = md_len; r.data = (void*)out;
    return r;
#else
    (void)key; (void)hash_type; (void)data;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}

ax_arr ax_hmac_sum_file(ax_arr key, int hash_type, ax_str path) {
#ifdef HAVE_OPENSSL
    const EVP_MD* md = hash_type_to_md(hash_type);
    if (!md) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    char* cpath = NULL;
    {
        char* buf = (char*)ax_alloc((size_t)(ax_str_len(path) + 1));
        if (!buf) {
            ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
            return empty;
        }
        memcpy(buf, ax_str_data(path), (size_t)ax_str_len(path));
        buf[ax_str_len(path)] = '\0';
        cpath = buf;
    }
    FILE* f = fopen(cpath, "rb");
    ax_free(cpath);
    if (!f) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }

    int64_t klen = 0;
    unsigned char* kbuf = ax_arr_to_bytes(key, &klen);
    if (!kbuf) {
        fclose(f);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }

    /* 流式读取文件并逐块更新 HMAC */
    HMAC_CTX* hctx = HMAC_CTX_new();
    if (!hctx) {
        ax_free(kbuf);
        fclose(f);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    if (HMAC_Init_ex(hctx, kbuf, (int)klen, md, NULL) != 1) {
        ax_free(kbuf);
        HMAC_CTX_free(hctx);
        fclose(f);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    ax_free(kbuf);

    unsigned char block[4096];
    size_t n;
    while ((n = fread(block, 1, sizeof(block), f)) > 0) {
        if (HMAC_Update(hctx, block, n) != 1) {
            HMAC_CTX_free(hctx);
            fclose(f);
            ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
            return empty;
        }
    }
    fclose(f);

    unsigned char md_out[EVP_MAX_MD_SIZE];
    unsigned int md_len = 0;
    if (HMAC_Final(hctx, md_out, &md_len) != 1) {
        HMAC_CTX_free(hctx);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    HMAC_CTX_free(hctx);

    unsigned char* out = (unsigned char*)ax_alloc(md_len);
    if (!out) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    memcpy(out, md_out, md_len);
    ax_arr r; r.len = md_len; r.cap = md_len; r.data = (void*)out;
    return r;
#else
    (void)key; (void)hash_type; (void)path;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}
