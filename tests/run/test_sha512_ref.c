#include <stdio.h>
#include <stdint.h>
#include <string.h>

/* Reference SHA-512 implementation using macros instead of function for rotr */
#define ROTR64(x, n) (((x) >> (n)) | ((x) << (64 - (n))))

static const uint64_t K[80] = {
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

static void sha512_transform_ref(uint64_t state[8], const uint8_t block[128]) {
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
        uint64_t s0 = ROTR64(w[i - 15], 1) ^ ROTR64(w[i - 15], 8) ^ (w[i - 15] >> 7);
        uint64_t s1 = ROTR64(w[i - 2], 19) ^ ROTR64(w[i - 2], 61) ^ (w[i - 2] >> 6);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint64_t a = state[0], b = state[1], c = state[2], d = state[3];
    uint64_t e = state[4], f = state[5], g = state[6], h = state[7];
    for (int i = 0; i < 80; i++) {
        uint64_t S1 = ROTR64(e, 14) ^ ROTR64(e, 18) ^ ROTR64(e, 41);
        uint64_t Ch = (e & f) ^ ((~e) & g);
        uint64_t temp1 = h + S1 + Ch + K[i] + w[i];
        uint64_t S0 = ROTR64(a, 28) ^ ROTR64(a, 34) ^ ROTR64(a, 39);
        uint64_t Maj = (a & b) ^ (a & c) ^ (b & c);
        uint64_t temp2 = S0 + Maj;
        h = g; g = f; f = e; e = d + temp1;
        d = c; c = b; b = a; a = temp1 + temp2;
    }
    state[0] += a; state[1] += b; state[2] += c; state[3] += d;
    state[4] += e; state[5] += f; state[6] += g; state[7] += h;
}

static void sha512_hash_ref(const uint8_t* data, int64_t len, uint8_t digest[64]) {
    uint64_t state[8] = {
        0x6a09e667f3bcc908ULL, 0xbb67ae8584caa73bULL, 0x3c6ef372fe94f82bULL, 0xa54ff53a5f1d36f1ULL,
        0x510e527fade682d1ULL, 0x9b05688c2b3e6c1fULL, 0x1f83d9abfb41bd6bULL, 0x5be0cd19137e2179ULL
    };
    uint64_t count = 0;
    uint8_t buffer[128];
    int64_t buflen = 0;
    memset(buffer, 0, 128);

    while (len > 0) {
        int64_t gap = 128 - buflen;
        if (len < gap) gap = len;
        memcpy(buffer + buflen, data, (size_t)gap);
        buflen += gap;
        count += (uint64_t)gap;
        data += gap;
        len -= gap;
        if (buflen == 128) {
            sha512_transform_ref(state, buffer);
            buflen = 0;
            memset(buffer, 0, 128);
        }
    }

    buffer[buflen++] = 0x80;
    if (buflen > 112) {
        while (buflen < 128) buffer[buflen++] = 0;
        sha512_transform_ref(state, buffer);
        buflen = 0;
        memset(buffer, 0, 128);
    }
    while (buflen < 112) buffer[buflen++] = 0;
    uint64_t bitlen = count * 8;
    for (int i = 0; i < 8; i++) {
        buffer[112 + i] = (uint8_t)((bitlen >> (56 - i * 8)) & 0xFF);
    }
    for (int i = 120; i < 128; i++) buffer[i] = 0;
    sha512_transform_ref(state, buffer);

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
    sha512_hash_ref(NULL, 0, digest);
    print_hex("Got:", digest, 64);
    printf("OpenSSL: cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e\n");
    printf("\n");

    printf("=== \"a\" ===\n");
    const char* s1 = "a";
    sha512_hash_ref((const uint8_t*)s1, 1, digest);
    print_hex("Got:", digest, 64);
    printf("OpenSSL: 1f40fc92da241694750979ee6cf582f2d5d7d28e18335de05abc54d0560e0f5302860c652bf08d560252aa5e74210546f369fbbbce8c12cfc7957b2652fe9a75\n");
    printf("\n");

    printf("=== \"abc\" ===\n");
    const char* s2 = "abc";
    sha512_hash_ref((const uint8_t*)s2, 3, digest);
    print_hex("Got:", digest, 64);
    printf("OpenSSL: ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f\n");
    printf("\n");

    /* Test 4: single zero byte */
    uint8_t zero = 0x00;
    sha512_hash_ref(&zero, 1, digest);
    print_hex("SHA-512(\\x00)", digest, 64);
    printf("OpenSSL: b8244d028981d693af7b456af8efa4cad63d282e19ff14942c246e50d9351d22704a802a71c3580b6370de4ceb293c324a8423342557d4e5c38438f0e36910ee\n");
    printf("\n");

    /* Test 5: "ab" */
    const char* s4 = "ab";
    sha512_hash_ref((const uint8_t*)s4, 2, digest);
    print_hex("SHA-512(\"ab\")", digest, 64);
    printf("OpenSSL: 2d408a0717ec188158278a796c689044361dc6fdde28d6f04973b80896e1823975cdbf12eb63f9e0591328ee235d80e9b5bf1aa6a44f4617ff3caf6400eb172d\n");
    printf("\n");

    /* Test 6: 128 zero bytes (one full block) */
    uint8_t zeros[128];
    memset(zeros, 0, 128);
    sha512_hash_ref(zeros, 128, digest);
    print_hex("SHA-512(128 zeros)", digest, 64);
    printf("OpenSSL: ab942f526272e456ed68a979f50202905ca903a141ed98443567b11ef0bf25a552d639051a01be58558122c58e3de07d749ee59ded36acf0c55cd91924d6ba11\n");
    printf("\n");

    /* Test 7: "message digest" */
    const char* s3 = "message digest";
    sha512_hash_ref((const uint8_t*)s3, 14, digest);
    print_hex("SHA-512(\"message digest\")", digest, 64);
    printf("OpenSSL: 107dbf389d9e9f71a3a95f6c055b9251bc5268c2be16d6c13492ea45b0199f3309e16455ab1e96118e8a905d5597b72038ddb372a89826046de66687bb420e7c\n");
    printf("\n");

    return 0;
}
