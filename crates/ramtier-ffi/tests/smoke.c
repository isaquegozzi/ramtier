#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "ramtier_core.h"

int main(void) {
    uint8_t zero[RAMTIER_PAGE_SIZE];
    uint8_t text[RAMTIER_PAGE_SIZE];
    uint8_t randp[RAMTIER_PAGE_SIZE];
    uint8_t out[RAMTIER_PAGE_SIZE];

    memset(zero, 0, sizeof(zero));

    const char *pat = "{\"class\":\"panel\",\"os\":\"freebsd-or-linux\",\"tier\":\"4k\"}\n";
    size_t plen = strlen(pat);
    for (size_t i = 0; i < RAMTIER_PAGE_SIZE; i++) {
        text[i] = (uint8_t)pat[i % plen];
    }

    uint64_t x = 0xDEADBEEFCAFEBABEULL;
    for (size_t i = 0; i < RAMTIER_PAGE_SIZE; i += 8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        memcpy(&randp[i], &x, 8);
    }

    assert(ramtier_classify_page_4k(zero, sizeof(zero)) == RAMTIER_CLASS_SAME_OR_ZERO);
    assert(ramtier_classify_page_4k(text, sizeof(text)) == RAMTIER_CLASS_COMPRESSIBLE);
    assert(ramtier_classify_page_4k(randp, sizeof(randp)) == RAMTIER_CLASS_INCOMPRESSIBLE);

    RamtierStore *store = ramtier_store_new(true);
    assert(store != NULL);

    assert(ramtier_store_put(store, 1, zero) == 0);
    assert(ramtier_store_put(store, 2, text) == 0);
    assert(ramtier_store_put(store, 3, randp) == 0);

    (void)ramtier_store_recompress_cold(store, 0);

    assert(ramtier_store_get(store, 1, out) == 0);
    assert(memcmp(out, zero, RAMTIER_PAGE_SIZE) == 0);
    assert(ramtier_store_get(store, 2, out) == 0);
    assert(memcmp(out, text, RAMTIER_PAGE_SIZE) == 0);
    assert(ramtier_store_get(store, 3, out) == 0);
    assert(memcmp(out, randp, RAMTIER_PAGE_SIZE) == 0);

    RamtierStoreStats st;
    assert(ramtier_store_stats(store, &st) == 0);
    assert(st.pages_total == 3);
    assert(st.same_pages == 1);
    assert(st.bypass_prefilter_pages == 1);

    /* Evict down to 2048 bytes: incompressible page 3 must be evicted first! */
    size_t evicted = ramtier_store_evict_budget(store, 2048);
    assert(evicted == 1);
    assert(ramtier_store_get(store, 3, out) != 0);
    assert(ramtier_store_get(store, 2, out) == 0);
    assert(memcmp(out, text, RAMTIER_PAGE_SIZE) == 0);

    ramtier_store_free(store);

    /* Test 64 KiB Entropy-Gated Large Folio C99 ABI (4 zero + 8 text + 4 random sub-pages). */
    static uint8_t folio_src[16 * RAMTIER_PAGE_SIZE];
    static uint8_t folio_out[16 * RAMTIER_PAGE_SIZE];
    for (size_t s = 0; s < 16; s++) {
        uint8_t *dst = folio_src + s * RAMTIER_PAGE_SIZE;
        if (s % 4 == 0) {
            memcpy(dst, zero, RAMTIER_PAGE_SIZE);
        } else if (s % 4 == 3) {
            memcpy(dst, randp, RAMTIER_PAGE_SIZE);
        } else {
            memcpy(dst, text, RAMTIER_PAGE_SIZE);
            dst[0] = (uint8_t)('A' + s);
        }
    }

    RamtierFolio *folio = ramtier_folio_compress(folio_src, sizeof(folio_src), false);
    assert(folio != NULL);
    RamtierFolioInfo fi1;
    assert(ramtier_folio_info(folio, &fi1) == 0);
    assert(fi1.folio_bytes == sizeof(folio_src));
    assert(fi1.same_subpages == 4);
    assert(fi1.bypass_subpages == 4);
    assert(!fi1.is_dense);

    (void)ramtier_folio_upgrade_dense(folio);
    RamtierFolioInfo fi2;
    assert(ramtier_folio_info(folio, &fi2) == 0);
    assert(fi2.stored_bytes <= fi1.stored_bytes);

    assert(ramtier_folio_decompress(folio, folio_out, sizeof(folio_out)) == 0);
    assert(memcmp(folio_out, folio_src, sizeof(folio_src)) == 0);
    ramtier_folio_free(folio);

    printf("ramtier-ffi C smoke test PASSED (stored=%zu bytes, evicted=%zu, folio64k=%zu bytes)\n",
           st.stored_bytes, evicted, fi2.stored_bytes);
    return 0;
}
