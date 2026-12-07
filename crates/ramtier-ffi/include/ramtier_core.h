#ifndef RAMTIER_CORE_H
#define RAMTIER_CORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RAMTIER_PAGE_SIZE 4096

#define RAMTIER_CLASS_SAME_OR_ZERO    0
#define RAMTIER_CLASS_COMPRESSIBLE    1
#define RAMTIER_CLASS_INCOMPRESSIBLE  2

typedef struct RamtierStore RamtierStore;
typedef struct RamtierFolio RamtierFolio;

typedef struct RamtierStoreStats {
    size_t pages_total;
    size_t same_pages;
    size_t compressed_pages;
    size_t dense_recompressed_pages;
    size_t bypass_prefilter_pages;
    size_t evicted_pages;
    size_t raw_bytes;
    size_t stored_bytes;
} RamtierStoreStats;

typedef struct RamtierFolioInfo {
    size_t folio_bytes;
    size_t stored_bytes;
    size_t bypass_subpages;
    size_t same_subpages;
    bool   is_dense;
} RamtierFolioInfo;

int32_t       ramtier_classify_page_4k(const uint8_t *page, size_t len);
RamtierStore *ramtier_store_new(bool use_prefilter);
void          ramtier_store_free(RamtierStore *store);
int32_t       ramtier_store_put(RamtierStore *store, uint64_t page_id, const uint8_t *page_4k);
int32_t       ramtier_store_get(RamtierStore *store, uint64_t page_id, uint8_t *out_4k);
uint64_t      ramtier_store_recompress_cold(RamtierStore *store, uint64_t min_age_ticks);
size_t        ramtier_store_evict_budget(RamtierStore *store, size_t max_stored_bytes);
int32_t       ramtier_store_stats(const RamtierStore *store, RamtierStoreStats *out);

RamtierFolio *ramtier_folio_compress(const uint8_t *src, size_t len, bool dense);
size_t        ramtier_folio_upgrade_dense(RamtierFolio *folio);
int32_t       ramtier_folio_decompress(const RamtierFolio *folio, uint8_t *out, size_t out_len);
int32_t       ramtier_folio_info(const RamtierFolio *folio, RamtierFolioInfo *out);
void          ramtier_folio_free(RamtierFolio *folio);

#ifdef __cplusplus
}
#endif

#endif /* RAMTIER_CORE_H */
