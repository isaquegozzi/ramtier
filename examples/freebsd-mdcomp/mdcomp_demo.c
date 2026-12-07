#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "ramtier_core.h"

/*
 * FreeBSD md(4)-style compressed memory-disk pager prototype using ramtier-ffi.
 * Exercises 320 mixed 4 KiB pages (256 structured desktop/daemon + 64 incompressible),
 * runs Tier-2 idle recompression, enforces a strict RAM pool budget (evicting
 * incompressible pages first), and verifies bit-exact page-in on all surviving pages.
 */

static void fill_desktop_page(uint8_t *page, uint32_t idx) {
    static const char *tokens[4] = {
        "{\"os\":\"freebsd\",\"pager\":\"mdcomp\",\"vm_obj\":\"anon\",\"slot\":",
        ",\"class\":\"browser-tab\",\"style\":\"padding:8px;color:#cdd6f4\",\"k\":\"",
        "\",\"children\":[null,null],\"state\":\"inactive\",\"ref\":\"",
        "\"},{\"node\":\"section\",\"aria\":\"workspace\",\"id\":\""
    };
    size_t pos = 0;
    uint64_t x = 0x9E3779B97F4A7C15ULL ^ (uint64_t)idx;
    int t = 0;
    while (pos < RAMTIER_PAGE_SIZE) {
        const char *tok = tokens[t++ & 3];
        size_t len = strlen(tok);
        if (pos + len > RAMTIER_PAGE_SIZE) len = RAMTIER_PAGE_SIZE - pos;
        memcpy(page + pos, tok, len);
        pos += len;
        if (pos + 8 <= RAMTIER_PAGE_SIZE) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            for (int b = 0; b < 8 && pos < RAMTIER_PAGE_SIZE; b++) {
                page[pos++] = (uint8_t)('a' + ((x >> (b * 4)) & 15));
            }
        }
    }
}

static void fill_incompressible_page(uint8_t *page, uint32_t idx) {
    uint64_t x = 0x5150CAFEBABE0001ULL ^ ((uint64_t)idx * 0x9E3779B97F4A7C15ULL);
    for (size_t i = 0; i < RAMTIER_PAGE_SIZE; i += 8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        memcpy(page + i, &x, 8);
    }
}

int main(void) {
    const uint32_t desktop_pages = 256;
    const uint32_t incomp_pages = 64;
    const uint32_t total_pages = desktop_pages + incomp_pages;

    uint8_t *orig = (uint8_t *)malloc((size_t)total_pages * RAMTIER_PAGE_SIZE);
    assert(orig != NULL);

    RamtierStore *store = ramtier_store_new(true);
    assert(store != NULL);

    for (uint32_t i = 0; i < desktop_pages; i++) {
        uint8_t *p = orig + (size_t)i * RAMTIER_PAGE_SIZE;
        fill_desktop_page(p, i);
        assert(ramtier_classify_page_4k(p, RAMTIER_PAGE_SIZE) == RAMTIER_CLASS_COMPRESSIBLE);
        assert(ramtier_store_put(store, i, p) == 0);
    }
    for (uint32_t i = 0; i < incomp_pages; i++) {
        uint32_t id = desktop_pages + i;
        uint8_t *p = orig + (size_t)id * RAMTIER_PAGE_SIZE;
        fill_incompressible_page(p, i);
        assert(ramtier_classify_page_4k(p, RAMTIER_PAGE_SIZE) == RAMTIER_CLASS_INCOMPRESSIBLE);
        assert(ramtier_store_put(store, id, p) == 0);
    }

    RamtierStoreStats st1;
    assert(ramtier_store_stats(store, &st1) == 0);
    assert(st1.bypass_prefilter_pages == incomp_pages);
    printf("Tier-1 (LZ4 + prefilter): raw=%zu KiB -> stored=%zu KiB (%.2f:1, prefilter_bypass=%zu)\n",
           st1.raw_bytes / 1024, st1.stored_bytes / 1024,
           (double)st1.raw_bytes / (double)st1.stored_bytes, st1.bypass_prefilter_pages);

    uint64_t saved_t2 = ramtier_store_recompress_cold(store, 0);
    RamtierStoreStats st2;
    assert(ramtier_store_stats(store, &st2) == 0);
    assert(saved_t2 > 0);
    assert(st2.dense_recompressed_pages == desktop_pages);
    printf("Tier-2 (LZ4+Huffman)    : raw=%zu KiB -> stored=%zu KiB (%.2f:1, extra_saved=%llu KiB)\n",
           st2.raw_bytes / 1024, st2.stored_bytes / 1024,
           (double)st2.raw_bytes / (double)st2.stored_bytes,
           (unsigned long long)(saved_t2 / 1024));

    /* Enforce RAM pool budget equal to compressible Tier-2 size: all 64 incompressible pages evict first! */
    size_t budget = st2.stored_bytes - (incomp_pages * RAMTIER_PAGE_SIZE);
    size_t evicted = ramtier_store_evict_budget(store, budget);
    assert(evicted == incomp_pages);

    /* Verify every single compressible desktop page survived and decodes bit-exact! */
    uint8_t out[RAMTIER_PAGE_SIZE];
    for (uint32_t i = 0; i < desktop_pages; i++) {
        assert(ramtier_store_get(store, i, out) == 0);
        assert(memcmp(out, orig + (size_t)i * RAMTIER_PAGE_SIZE, RAMTIER_PAGE_SIZE) == 0);
    }

    RamtierStoreStats st3;
    assert(ramtier_store_stats(store, &st3) == 0);
    printf("Tier-3 (Budget Evict)   : evicted=%zu incompressible pages -> surviving=%zu pages (%zu KiB, %.2f:1) [BIT-EXACT OK]\n",
           evicted, st3.pages_total, st3.stored_bytes / 1024,
           (double)st3.raw_bytes / (double)st3.stored_bytes);

    ramtier_store_free(store);
    free(orig);
    return 0;
}
