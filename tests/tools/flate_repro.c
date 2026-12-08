#include "D:/Project/axlang/axc/rtc/axrt.h"
#include "D:/Project/axlang/axc/rtc/axrt_internal.h"

void* ax_alloc(int64_t size) {
    void* p = malloc(size <= 0 ? 1 : (size_t)size);
    if (!p && size > 0) { fprintf(stderr, "OOM\n"); exit(1); }
    fprintf(stderr, "alloc %lld -> %p\n", (long long)size, p);
    return p;
}
void ax_free(void* p) {
    fprintf(stderr, "free %p\n", p);
    free(p);
}
void ax_str_owned_forget(const void* p) { (void)p; }

#include "D:/Project/axlang/axc/rtc/compress/flate/axrt_flate.c"

int main(void) {
    int64_t data[3] = {1, 2, 3};
    ax_arr a;
    a.data = (int64_t*)data; a.len = 3; a.cap = 3;

    fprintf(stderr, "calling ax_flate_compress\n"); fflush(stderr);
    ax_arr r = ax_flate_compress(a);
    fprintf(stderr, "compress returned, len=%lld data=%p\n", (long long)r.len, (void*)r.data); fflush(stderr);
    if (r.data) ax_free(r.data);

    fprintf(stderr, "calling ax_flate_decompress\n"); fflush(stderr);
    ax_arr r2 = ax_flate_decompress(a);
    fprintf(stderr, "decompress returned, len=%lld data=%p\n", (long long)r2.len, (void*)r2.data); fflush(stderr);
    if (r2.data) ax_free(r2.data);

    fprintf(stderr, "ok\n"); fflush(stderr);
    return 0;
}
