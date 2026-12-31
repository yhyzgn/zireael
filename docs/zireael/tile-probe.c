// Standalone synthetic RGB24 probe. No screen capture, sockets or RustDesk code.
// cc -std=c11 -O3 -Wall -Wextra -Werror tile-probe.c -lzstd -o /tmp/tile-probe
#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <zstd.h>

enum { EDGE = 64, BYTES = EDGE * EDGE * 3, SAMPLES = 100, WARMUP = 5 };
static double now_ms(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) exit(1);
    return 1000.0 * t.tv_sec + 1e-6 * t.tv_nsec;
}
static int cmp(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}
static void fill(uint8_t *src, size_t bytes, int noise) {
    uint32_t r = 12345;
    for (size_t i = 0; i < bytes; i += 3) {
        r = 1664525u * r + 1013904223u;
        size_t x = i / 3 % EDGE, y = i / 3 / EDGE;
        int ink = (y % 16 < 11 && x % 8 < 6 && r >> 30 == 0);
        for (int c = 0; c < 3; c++)
            src[i+c] = noise ? (uint8_t)(r >> (8 * (c + 1))) : (ink ? 214 : 24) + c * 8;
    }
}
static void run(size_t total, int percent, int noise) {
    size_t n = (total * percent + 99) / 100, cap = ZSTD_compressBound(BYTES);
    uint8_t *src = malloc(n * BYTES), *out = malloc(n * BYTES), *wire = malloc(n * cap);
    size_t *sizes = malloc(n * sizeof(*sizes));
    ZSTD_CCtx *enc = ZSTD_createCCtx();
    ZSTD_DCtx *dec = ZSTD_createDCtx();
    if (!src || !out || !wire || !sizes || !enc || !dec) exit(2);
    fill(src, n * BYTES, noise);
    double et[SAMPLES], dt[SAMPLES];
    size_t payload = 0;
    for (int k = -WARMUP; k < SAMPLES; ++k) {
        payload = 0;
        double t0 = now_ms();
        for (size_t i = 0; i < n; ++i) {
            uint8_t *dst = wire + i * cap, *in = src + i * BYTES;
            size_t len = ZSTD_compressCCtx(enc, dst, cap, in, BYTES, 1);
            if (ZSTD_isError(len)) exit(3);
            if (len >= BYTES) {
                memcpy(dst, in, BYTES);
                len = BYTES;
            }
            payload += (sizes[i] = len);
        }
        double t1 = now_ms();
        for (size_t i = 0; i < n; ++i) {
            uint8_t *dst = out + i * BYTES, *in = wire + i * cap;
            if (sizes[i] == BYTES) memcpy(dst, in, BYTES);
            else if (ZSTD_decompressDCtx(dec, dst, BYTES, in, sizes[i]) != BYTES) exit(4);
        }
        double t2 = now_ms();
        if (memcmp(src, out, n * BYTES)) exit(5);
        if (k >= 0) { et[k] = t1 - t0; dt[k] = t2 - t1; }
    }
    qsort(et, SAMPLES, sizeof(double), cmp);
    qsort(dt, SAMPLES, sizeof(double), cmp);
    printf("%s,%zu,%d,%zu,%zu,%.2f,%.2f,%.2f,%.2f,%.2f\n", noise ? "noise" : "two-color",
           total, percent, n, payload, payload * 8.0 * 60 / 1e6, et[49], et[94], dt[49], dt[94]);
    ZSTD_freeCCtx(enc); ZSTD_freeDCtx(dec);
    free(sizes); free(wire); free(out); free(src);
}
int main(void) {
    fprintf(stderr, "zstd %s; 64x64 RGB24; 100 samples after 5 warmups\n", ZSTD_versionString());
    puts("scene,grid_tiles,dirty_pct,tiles_sent,bytes,mbps_at_60,enc_p50_ms,enc_p95_ms,dec_p50_ms,dec_p95_ms");
    for (size_t grid = 510; grid <= 2040; grid *= 4) {
        run(grid, 5, 0); run(grid, 100, 0); run(grid, 100, 1);
    }
}
