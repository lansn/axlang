#include <stdio.h>
#include <stdint.h>
#include <string.h>

#define SHA512_DIGEST_LEN 64
#define SHA512_BLOCK_LEN 128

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

static void print_state(const char* label, uint64_t state[8]) {
    printf("%s: ", label);
    for (int i = 0; i < 8; i++) printf("%016llx ", (unsigned long long)state[i]);
    printf("\n");
}

static void sha512_transform(uint64_t state[8], const uint8_t block[128], int debug) {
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
    if (debug) {
        printf("  w[0..15]:");
        for (int i = 0; i < 16; i++) printf(" %016llx", (unsigned long long)w[i]);
        printf("\n");
    }
    for (int i = 16; i < 80; i++) {
        uint64_t s0 = sha512_rotr(w[i - 15], 1) ^ sha512_rotr(w[i - 15], 8) ^ (w[i - 15] >> 7);
        uint64_t s1 = sha512_rotr(w[i - 2], 19) ^ sha512_rotr(w[i - 2], 61) ^ (w[i - 2] >> 6);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    if (debug) {
        printf("  w[16..79]:");
        for (int i = 16; i < 80; i++) printf(" %016llx", (unsigned long long)w[i]);
        printf("\n");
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
        if (debug && i < 4) {
            printf("  round %d: a=%016llx b=%016llx c=%016llx d=%016llx e=%016llx f=%016llx g=%016llx h=%016llx\n",
                i, (unsigned long long)a, (unsigned long long)b, (unsigned long long)c,
                (unsigned long long)d, (unsigned long long)e, (unsigned long long)f,
                (unsigned long long)g, (unsigned long long)h);
        }
    }
    state[0] += a; state[1] += b; state[2] += c; state[3] += d;
    state[4] += e; state[5] += f; state[6] += g; state[7] += h;
}

static void sha512_init(uint64_t state[8]) {
    state[0] = 0x6a09e667f3bcc908ULL;
    state[1] = 0xbb67ae8584caa73bULL;
    state[2] = 0x3c6ef372fe94f82bULL;
    state[3] = 0xa54ff53a5f1d36f1ULL;
    state[4] = 0x510e527fade682d1ULL;
    state[5] = 0x9b05688c2b3e6c1fULL;
    state[6] = 0x1f83d9abfb41bd6bULL;
    state[7] = 0x5be0cd19137e2179ULL;
}

void sha512_hash(const uint8_t* data, int64_t len, uint8_t digest[64], int debug) {
    uint64_t state[8];
    uint64_t count = 0;
    uint8_t buffer[128];
    int64_t buflen = 0;
    memset(buffer, 0, 128);

    sha512_init(state);
    if (debug) print_state("init", state);

    while (len > 0) {
        int64_t gap = 128 - buflen;
        if (len < gap) gap = len;
        memcpy(buffer + buflen, data, (size_t)gap);
        buflen += gap;
        count += (uint64_t)gap;
        data += gap;
        len -= gap;
        if (buflen == 128) {
            sha512_transform(state, buffer, debug);
            buflen = 0;
            memset(buffer, 0, 128);
        }
    }

    /* Padding */
    buffer[buflen++] = 0x80;
    if (buflen > 112) {
        while (buflen < 128) buffer[buflen++] = 0;
        sha512_transform(state, buffer, debug);
        buflen = 0;
        memset(buffer, 0, 128);
    }
    while (buflen < 112) buffer[buflen++] = 0;
    uint64_t bitlen = count * 8;
    for (int i = 0; i < 8; i++) {
        buffer[112 + i] = (uint8_t)((bitlen >> (56 - i * 8)) & 0xFF);
    }
    for (int i = 120; i < 128; i++) buffer[i] = 0;
    if (debug) {
        printf("  final block:");
        for (int i = 0; i < 128; i++) printf(" %02x", buffer[i]);
        printf("\n");
    }
    sha512_transform(state, buffer, debug);

    for (int i = 0; i < 8; i++) {
        digest[i * 8]     = (uint8_t)(state[i] >> 56);
        digest[i * 8 + 1] = (uint8_t)((state[i] >> 48) & 0xFF);
        digest[i * 8 + 2] = (uint8_t)((state[i] >> 40) & 0xFF);
        digest[i * 8 + 3] = (uint8_t)((state[i] >> 32) & 0xFF);
        digest[i * 8 + 4] = (uint8_t)((state[i] >> 24) & 0xFF);
        digest[i * 8 + 5] = (uint8_t)((state[i] >> 16) & 0xFF);
        digest[i * 8 + 6] = (uint8_t)((state[i] >> 8) & 0xFF);
        digest[i * 8 + 7] = (uint8_t)(state[i] & 0xFF);
    }
}

static void print_hex(const char* label, const uint8_t* data, int len) {
    printf("%s: ", label);
    for (int i = 0; i < len; i++) printf("%02x", data[i]);
    printf("\n");
}

int main() {
    uint8_t digest[64];

    printf("=== Empty string ===\n");
    sha512_hash(NULL, 0, digest, 1);
    print_hex("Got:", digest, 64);
    printf("OpenSSL: cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e\n");
    printf("\n");

    printf("=== \"a\" ===\n");
    const char* s1 = "a";
    sha512_hash((const uint8_t*)s1, 1, digest, 1);
    print_hex("Got:", digest, 64);
    printf("OpenSSL: 1f40fc92da241694750979ee6cf582f2d5d7d28e18335de05abc54d0560e0f5302860c652bf08d560252aa5e74210546f369fbbbce8c12cfc7957b2652fe9a75\n");
    printf("\n");

    return 0;
}
