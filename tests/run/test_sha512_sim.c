#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include <stdlib.h>

static const uint64_t sha512_k[80] = {
    0x428a2f98d728ae22ULL, 0x7137449123ef65cdULL, 0xb5c0fbcfec4d3b2fULL, 0xe9b5dba58189dbbcULL,
    0x3956c25bf348b538ULL, 0x59f111f1b605d019ULL, 0x923f82a4af194f9bULL, 0xab1c5ed5da6d8118ULL,
    0xd807aa98a3030242ULL, 0x12835b0145706fbeULL, 0x243185be4ee4b28cULL, 0x550c7dc3d5ffb4e2ULL,
    0x72be5d74f27b896fULL, 0x80deb1fe3b1696b1ULL, 0x9bdc06a725c71235ULL, 0xc19bf174cf692694ULL,
    0xe49b69c19ef14ad2ULL, 0xefbe4786384f25e3ULL, 0x0fc19dc68b8cd5b5ULL, 0x240ca1cc77ac9c65ULL,
    0x2de92c6f592b0275ULL, 0x4a7484aa6ea6e483ULL, 0x5cb0a9dcbd41fbd4ULL, 0x76f988da831153b5ULL,
    0x983e5152ee66dfabULL, 0xa831c66d2db43210ULL, 0xb00327c898fb213fULL, 0xbf597fc7beef0ee4ULL,
    0xc6e00bf33da88fc2ULL, 0xd5a79147930aa725ULL, 0x06ca6351e003826fULL, 0x142929670a0e6e70ULL,
    0x27b70a8546d22ffcULL, 0x2e1b21385c26c926ULL, 0x4d2c6dfc5ac42aedULL, 0x53380d139d95b3dfULL,
    0x650a73548baf63deULL, 0x766a0abb3c77b2a8ULL, 0x81c2c92e47edaee6ULL, 0x92722c851482353bULL,
    0xa2bfe8a14cf10364ULL, 0xa81a664bbc423001ULL, 0xc24b8b70d0f89791ULL, 0xc76c51a30654be30ULL,
    0xd192e819d6ef5218ULL, 0xd69906245565a910ULL, 0xf40e35855771202aULL, 0x106aa07032bbd1b8ULL,
    0x19a4c116b8d2d0c8ULL, 0x1e376c085141ab53ULL, 0x2748774cdf8eeb99ULL, 0x34b0bcb5e19b48a8ULL,
    0x391c0cb3c5c95a63ULL, 0x4ed8aa4ae3418acbULL, 0x5b9cca4f7763e373ULL, 0x682e6ff3d6b2b8a3ULL,
    0x748f82ee5defb2fcULL, 0x78a5636f43172f60ULL, 0x84c87814a1f0ab72ULL, 0x8cc702081a6439ecULL,
    0x90befffa23631e28ULL, 0xa4506cebde82bde9ULL, 0xbef9a3f7b2c67915ULL, 0xc67178f2e372532bULL,
    0xca273eceea26619cULL, 0xd186b8c721c0c207ULL, 0xeada7dd6cde0eb1eULL, 0xf57d4f7fee6ed178ULL,
    0x06f067aa72176fbaULL, 0x0a637dc5a2c898a6ULL, 0x113f9804bef90daeULL, 0x1b710b35131c471bULL,
    0x28db77f523047d84ULL, 0x32caab7b40c72493ULL, 0x3c9ebe0a15c9bebcULL, 0x431d67c49c100d4cULL,
    0x4cc5d4becb3e42b6ULL, 0x597f299cfc657e2aULL, 0x5fcb6fab3ad6faecULL, 0x6c44198c4a475817ULL
};

static uint64_t sha512_rotr(uint64_t x, int n) {
    return (x >> n) | (x << (64 - n));
}

static void sha512_transform(uint64_t state[8], const uint8_t block[128]) {
    uint64_t w[80];
    for (int i = 0; i < 16; i++) {
        w[i] = ((uint64_t)block[i * 8] << 56) |
               ((uint64_t)block[i * 8 + 1] << 48) |
               ((uint64_t)block[i * 8 + 2] << 40) |
               ((uint64_t)block[i * 8 + 3] << 32) |
               ((uint64_t)block[i * 8 + 4] << 24) |
               ((uint64_t)block[i * 8 + 5] << 16) |
               ((uint64_t)block[i * 8 + 6] << 8)  |
               ((uint64_t)block[i * 8 + 7]);
    }
    for (int i = 16; i < 80; i++) {
        uint64_t s0 = sha512_rotr(w[i - 15], 1) ^ sha512_rotr(w[i - 15], 8) ^ (w[i - 15] >> 7);
        uint64_t s1 = sha512_rotr(w[i - 2], 19) ^ sha512_rotr(w[i - 2], 61) ^ (w[i - 2] >> 6);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint64_t a = state[0], b = state[1], c = state[2], d = state[3];
    uint64_t e = state[4], f = state[5], g = state[6], h = state[7];
    for (int i = 0; i < 80; i++) {
        uint64_t s1 = sha512_rotr(e, 14) ^ sha512_rotr(e, 18) ^ sha512_rotr(e, 41);
        uint64_t ch = (e & f) ^ ((~e) & g);
        uint64_t temp1 = h + s1 + ch + sha512_k[i] + w[i];
        uint64_t s0 = sha512_rotr(a, 28) ^ sha512_rotr(a, 34) ^ sha512_rotr(a, 39);
        uint64_t maj = (a & b) ^ (a & c) ^ (b & c);
        uint64_t temp2 = s0 + maj;
        h = g; g = f; f = e; e = d + temp1;
        d = c; c = b; b = a; a = temp1 + temp2;
    }
    state[0] += a; state[1] += b; state[2] += c; state[3] += d;
    state[4] += e; state[5] += f; state[6] += g; state[7] += h;
}

typedef struct {
    uint64_t state[8];
    uint64_t count;
    uint8_t buffer[128];
} sha512_ctx;

static void sha512_init(sha512_ctx* ctx) {
    ctx->state[0] = 0x6a09e667f3bcc908ULL;
    ctx->state[1] = 0xbb67ae8584caa73bULL;
    ctx->state[2] = 0x3c6ef372fe94f82bULL;
    ctx->state[3] = 0xa54ff53a5f1d36f1ULL;
    ctx->state[4] = 0x510e527fade682d1ULL;
    ctx->state[5] = 0x9b05688c2b3e6c1fULL;
    ctx->state[6] = 0x1f83d9abfb41bd6bULL;
    ctx->state[7] = 0x5be0cd19137e2179ULL;
    ctx->count = 0;
    memset(ctx->buffer, 0, 128);
}

static void sha512_update(sha512_ctx* ctx, const uint8_t* data, int64_t len) {
    int64_t i = 0;
    while (len > 0) {
        int64_t gap = 128 - (int64_t)(ctx->count & 127);
        if (len < gap) gap = len;
        memcpy(ctx->buffer + (ctx->count & 127), data + i, (size_t)gap);
        ctx->count += (uint64_t)gap;
        len -= gap;
        i += gap;
        if ((ctx->count & 127) == 0) {
            sha512_transform(ctx->state, ctx->buffer);
        }
    }
}

static void sha512_final(sha512_ctx* ctx, uint8_t digest[64]) {
    uint64_t count = ctx->count;
    uint8_t pad[128];
    pad[0] = 0x80;
    memset(pad + 1, 0, 127);
    int64_t padlen = (count % 128 < 112) ? (111 - (int64_t)(count % 128)) : (239 - (int64_t)(count % 128));
    sha512_update(ctx, pad, (int64_t)(padlen + 1));
    uint64_t bitlen = count * 8;
    uint8_t bits[16] = {0};
    for (int i = 0; i < 8; i++) {
        bits[15 - i] = (uint8_t)((bitlen >> (i * 8)) & 0xFF);
    }
    sha512_update(ctx, bits, 16);
    for (int i = 0; i < 8; i++) {
        digest[i * 8]     = (uint8_t)(ctx->state[i] >> 56);
        digest[i * 8 + 1] = (uint8_t)((ctx->state[i] >> 48) & 0xFF);
        digest[i * 8 + 2] = (uint8_t)((ctx->state[i] >> 40) & 0xFF);
        digest[i * 8 + 3] = (uint8_t)((ctx->state[i] >> 32) & 0xFF);
        digest[i * 8 + 4] = (uint8_t)((ctx->state[i] >> 24) & 0xFF);
        digest[i * 8 + 5] = (uint8_t)((ctx->state[i] >> 16) & 0xFF);
        digest[i * 8 + 6] = (uint8_t)((ctx->state[i] >> 8) & 0xFF);
        digest[i * 8 + 7] = (uint8_t)(ctx->state[i] & 0xFF);
    }
}

typedef struct { int64_t len, cap; void* data; } ax_arr;

void* ax_alloc(int64_t size) {
    void* p = malloc(size <= 0 ? 1 : (size_t)size);
    return p;
}

void ax_free(void* p) { free(p); }

ax_arr ax_sha512_sum(ax_arr data) {
    sha512_ctx ctx;
    sha512_init(&ctx);
    int64_t* int_data = (int64_t*)data.data;
    uint8_t* byte_buf = (uint8_t*)ax_alloc(data.len);
    for (int64_t i = 0; i < data.len; i++) {
        byte_buf[i] = (uint8_t)(int_data[i] & 0xFF);
    }
    sha512_update(&ctx, (const uint8_t*)byte_buf, data.len);
    ax_free(byte_buf);
    uint8_t digest[64];
    sha512_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(64 * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < 64; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = 64;
    a.cap = 64;
    return a;
}

void print_hex(const char* label, const uint8_t* data, int len) {
    printf("%s: ", label);
    for (int i = 0; i < len; i++) printf("%02x", data[i]);
    printf("\n");
}

int main() {
    /* Simulate sum([97]) */
    {
        int64_t elems[] = {97};
        ax_arr data;
        data.len = 1;
        data.cap = 1;
        data.data = elems;
        ax_arr result = ax_sha512_sum(data);
        int64_t* out = (int64_t*)result.data;
        printf("sim sum([97]): ");
        for (int i = 0; i < 64; i++) printf("%02x", (uint8_t)out[i]);
        printf("\n");
    }

    /* Direct call */
    {
        sha512_ctx ctx;
        sha512_init(&ctx);
        const uint8_t* data = (const uint8_t*)"a";
        sha512_update(&ctx, data, 1);
        uint8_t digest[64];
        sha512_final(&ctx, digest);
        printf("direct  \"a\": ");
        print_hex("", digest, 64);
    }

    return 0;
}
