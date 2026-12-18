/* axrt_aes.c -- axlang 运行时模块：AES 加密（对标 Go crypto/aes，FIPS 197）
 * 依赖 OpenSSL EVP 接口。若未安装 OpenSSL，这些函数返回错误码/空数组。
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

#ifdef HAVE_OPENSSL
#include <openssl/evp.h>
#endif

/* 把 ax_arr（int[]，元素为 int64_t 字节值 0..255）转换为 unsigned char 缓冲区。
 * 返回 ax_alloc 分配的缓冲区，失败返回 NULL；调用方负责 ax_free。
 * out_len 若非 NULL 会写入字节长度。 */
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

/* 把 unsigned char 缓冲区包装成 ax_arr（int[]）。调用方无需释放 data，
 * ax_arr 离开作用域时由运行时 drop 释放。 */
static ax_arr bytes_to_ax_arr(unsigned char* buf, int64_t len) {
    ax_arr r;
    r.len = len;
    r.cap = len;
    r.data = (void*)buf;
    return r;
}

ax_arr ax_aes_new_cipher(ax_arr key) {
#ifdef HAVE_OPENSSL
    if (key.len != 16 && key.len != 24 && key.len != 32) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    EVP_CIPHER_CTX* ctx = EVP_CIPHER_CTX_new();
    if (!ctx) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    int64_t klen = 0;
    unsigned char* kbuf = ax_arr_to_bytes(key, &klen);
    if (!kbuf) {
        EVP_CIPHER_CTX_free(ctx);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    const EVP_CIPHER* cipher = (key.len == 16) ? EVP_aes_128_ecb() :
                               (key.len == 24) ? EVP_aes_192_ecb() :
                                                  EVP_aes_256_ecb();
    if (EVP_CipherInit_ex(ctx, cipher, NULL, kbuf, NULL, 1) != 1) {
        ax_free(kbuf);
        EVP_CIPHER_CTX_free(ctx);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    ax_free(kbuf);
    /* 把 EVP_CIPHER_CTX* 作为句柄封装进 ax_arr 返回 */
    ax_arr r; r.len = 1; r.cap = 1; r.data = (void*)ctx;
    return r;
#else
    (void)key;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}

ax_arr ax_aes_encrypt(ax_arr cipher, ax_arr plaintext) {
#ifdef HAVE_OPENSSL
    if (cipher.len != 1 || !cipher.data || plaintext.len == 0 || plaintext.len % 16 != 0) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    EVP_CIPHER_CTX* ctx = (EVP_CIPHER_CTX*)cipher.data;
    int64_t plen = 0;
    unsigned char* in = ax_arr_to_bytes(plaintext, &plen);
    if (!in) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    unsigned char* out = (unsigned char*)ax_alloc((size_t)plaintext.len);
    if (!out) {
        ax_free(in);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    int len = 0;
    int total = 0;
    if (EVP_CipherInit_ex(ctx, NULL, NULL, NULL, NULL, 1) != 1) {
        ax_free(in);
        ax_free(out);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    if (EVP_CipherUpdate(ctx, out, &len, in, (int)plen) != 1) {
        ax_free(in);
        ax_free(out);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    total = len;
    if (EVP_CipherFinal_ex(ctx, out + total, &len) != 1) {
        ax_free(in);
        ax_free(out);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    total += len;
    ax_free(in);
    return bytes_to_ax_arr(out, total);
#else
    (void)cipher; (void)plaintext;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}

ax_arr ax_aes_decrypt(ax_arr cipher, ax_arr ciphertext) {
#ifdef HAVE_OPENSSL
    if (cipher.len != 1 || !cipher.data || ciphertext.len == 0 || ciphertext.len % 16 != 0) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    EVP_CIPHER_CTX* ctx = (EVP_CIPHER_CTX*)cipher.data;
    int64_t clen = 0;
    unsigned char* in = ax_arr_to_bytes(ciphertext, &clen);
    if (!in) {
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    unsigned char* out = (unsigned char*)ax_alloc((size_t)ciphertext.len);
    if (!out) {
        ax_free(in);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    int len = 0;
    int total = 0;
    if (EVP_CipherInit_ex(ctx, NULL, NULL, NULL, NULL, 0) != 1) {
        ax_free(in);
        ax_free(out);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    if (EVP_CipherUpdate(ctx, out, &len, in, (int)clen) != 1) {
        ax_free(in);
        ax_free(out);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    total = len;
    if (EVP_CipherFinal_ex(ctx, out + total, &len) != 1) {
        ax_free(in);
        ax_free(out);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }
    total += len;
    ax_free(in);
    return bytes_to_ax_arr(out, total);
#else
    (void)cipher; (void)ciphertext;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}

/* 把 ax_str 转换为空终止的 C 字符串，返回 ax_alloc 分配的缓冲区，
 * 失败返回 NULL。调用方负责 ax_free。 */
static char* ax_str_to_cstr(ax_str s) {
    char* buf = (char*)ax_alloc((size_t)(ax_str_len(s) + 1));
    if (!buf) return NULL;
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = '\0';
    return buf;
}

int ax_aes_encrypt_file(ax_str key_file, ax_str src, ax_str dst) {
#ifdef HAVE_OPENSSL
    char* kpath = ax_str_to_cstr(key_file);
    char* spath = ax_str_to_cstr(src);
    char* dpath = ax_str_to_cstr(dst);
    if (!kpath || !spath || !dpath) {
        ax_free(kpath); ax_free(spath); ax_free(dpath);
        return -1;
    }

    /* 读取密钥文件 */
    FILE* kf = fopen(kpath, "rb");
    if (!kf) { ax_free(kpath); ax_free(spath); ax_free(dpath); return -1; }
    fseek(kf, 0, SEEK_END);
    long ksize = ftell(kf);
    fseek(kf, 0, SEEK_SET);
    ax_free(kpath);
    if (ksize != 16 && ksize != 24 && ksize != 32) { fclose(kf); ax_free(spath); ax_free(dpath); return -1; }
    unsigned char* kbuf = (unsigned char*)ax_alloc((size_t)ksize);
    if (!kbuf) { fclose(kf); ax_free(spath); ax_free(dpath); return -1; }
    if (fread(kbuf, 1, (size_t)ksize, kf) != (size_t)ksize) { ax_free(kbuf); fclose(kf); ax_free(spath); ax_free(dpath); return -1; }
    fclose(kf);

    EVP_CIPHER_CTX* ctx = EVP_CIPHER_CTX_new();
    if (!ctx) { ax_free(kbuf); ax_free(spath); ax_free(dpath); return -1; }
    const EVP_CIPHER* cipher = (ksize == 16) ? EVP_aes_128_ecb() :
                               (ksize == 24) ? EVP_aes_192_ecb() :
                                              EVP_aes_256_ecb();
    if (EVP_CipherInit_ex(ctx, cipher, NULL, kbuf, NULL, 1) != 1) {
        EVP_CIPHER_CTX_free(ctx);
        ax_free(kbuf);
        ax_free(spath);
        ax_free(dpath);
        return -1;
    }
    ax_free(kbuf);

    /* 读取源文件 */
    FILE* sf = fopen(spath, "rb");
    if (!sf) { EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1; }
    fseek(sf, 0, SEEK_END);
    long ssize = ftell(sf);
    fseek(sf, 0, SEEK_SET);
    if (ssize == 0 || ssize % 16 != 0) { fclose(sf); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1; }
    unsigned char* in = (unsigned char*)ax_alloc((size_t)ssize);
    if (!in) { fclose(sf); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1; }
    if (fread(in, 1, (size_t)ssize, sf) != (size_t)ssize) { ax_free(in); fclose(sf); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1; }
    fclose(sf);

    unsigned char* out = (unsigned char*)ax_alloc((size_t)ssize);
    if (!out) { ax_free(in); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1; }

    int len = 0, total = 0;
    if (EVP_CipherUpdate(ctx, out, &len, in, (int)ssize) != 1) {
        ax_free(in); ax_free(out); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1;
    }
    total = len;
    if (EVP_CipherFinal_ex(ctx, out + total, &len) != 1) {
        ax_free(in); ax_free(out); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1;
    }
    total += len;
    ax_free(in);
    EVP_CIPHER_CTX_free(ctx);

    /* 写入目标文件 */
    FILE* df = fopen(dpath, "wb");
    if (!df) { ax_free(out); ax_free(spath); ax_free(dpath); return -1; }
    if (fwrite(out, 1, (size_t)total, df) != (size_t)total) {
        ax_free(out); fclose(df); ax_free(spath); ax_free(dpath); return -1;
    }
    fclose(df);
    ax_free(out);
    ax_free(spath);
    ax_free(dpath);
    return 0;
#else
    (void)key_file; (void)src; (void)dst;
    return -1;
#endif
}

int ax_aes_decrypt_file(ax_str key_file, ax_str src, ax_str dst) {
#ifdef HAVE_OPENSSL
    char* kpath = ax_str_to_cstr(key_file);
    char* spath = ax_str_to_cstr(src);
    char* dpath = ax_str_to_cstr(dst);
    if (!kpath || !spath || !dpath) {
        ax_free(kpath); ax_free(spath); ax_free(dpath);
        return -1;
    }

    /* 读取密钥文件 */
    FILE* kf = fopen(kpath, "rb");
    if (!kf) { ax_free(kpath); ax_free(spath); ax_free(dpath); return -1; }
    fseek(kf, 0, SEEK_END);
    long ksize = ftell(kf);
    fseek(kf, 0, SEEK_SET);
    ax_free(kpath);
    if (ksize != 16 && ksize != 24 && ksize != 32) { fclose(kf); ax_free(spath); ax_free(dpath); return -1; }
    unsigned char* kbuf = (unsigned char*)ax_alloc((size_t)ksize);
    if (!kbuf) { fclose(kf); ax_free(spath); ax_free(dpath); return -1; }
    if (fread(kbuf, 1, (size_t)ksize, kf) != (size_t)ksize) { ax_free(kbuf); fclose(kf); ax_free(spath); ax_free(dpath); return -1; }
    fclose(kf);

    EVP_CIPHER_CTX* ctx = EVP_CIPHER_CTX_new();
    if (!ctx) { ax_free(kbuf); ax_free(spath); ax_free(dpath); return -1; }
    const EVP_CIPHER* cipher = (ksize == 16) ? EVP_aes_128_ecb() :
                               (ksize == 24) ? EVP_aes_192_ecb() :
                                              EVP_aes_256_ecb();
    if (EVP_CipherInit_ex(ctx, cipher, NULL, kbuf, NULL, 0) != 1) {
        EVP_CIPHER_CTX_free(ctx);
        ax_free(kbuf);
        ax_free(spath);
        ax_free(dpath);
        return -1;
    }
    ax_free(kbuf);

    FILE* sf = fopen(spath, "rb");
    if (!sf) { EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1; }
    fseek(sf, 0, SEEK_END);
    long ssize = ftell(sf);
    fseek(sf, 0, SEEK_SET);
    if (ssize == 0 || ssize % 16 != 0) { fclose(sf); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1; }
    unsigned char* in = (unsigned char*)ax_alloc((size_t)ssize);
    if (!in) { fclose(sf); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1; }
    if (fread(in, 1, (size_t)ssize, sf) != (size_t)ssize) { ax_free(in); fclose(sf); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1; }
    fclose(sf);

    unsigned char* out = (unsigned char*)ax_alloc((size_t)ssize);
    if (!out) { ax_free(in); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1; }

    int len = 0, total = 0;
    if (EVP_CipherUpdate(ctx, out, &len, in, (int)ssize) != 1) {
        ax_free(in); ax_free(out); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1;
    }
    total = len;
    if (EVP_CipherFinal_ex(ctx, out + total, &len) != 1) {
        ax_free(in); ax_free(out); EVP_CIPHER_CTX_free(ctx); ax_free(spath); ax_free(dpath); return -1;
    }
    total += len;
    ax_free(in);
    EVP_CIPHER_CTX_free(ctx);

    FILE* df = fopen(dpath, "wb");
    if (!df) { ax_free(out); ax_free(spath); ax_free(dpath); return -1; }
    if (fwrite(out, 1, (size_t)total, df) != (size_t)total) {
        ax_free(out); fclose(df); ax_free(spath); ax_free(dpath); return -1;
    }
    fclose(df);
    ax_free(out);
    ax_free(spath);
    ax_free(dpath);
    return 0;
#else
    (void)key_file; (void)src; (void)dst;
    return -1;
#endif
}
