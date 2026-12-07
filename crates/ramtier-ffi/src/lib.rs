use core::slice;
use ramtier_core::entropy::{PageClass, fast_classify_page};
use ramtier_core::folio::{CompressedFolio, FolioTier, compress_folio_gated};
use ramtier_core::page_store::{STORE_PAGE_SIZE, TieredPageStore};

/// Opaque handle to a `TieredPageStore` exposed over C ABI.
pub struct RamtierStore {
    inner: TieredPageStore,
}

/// Opaque handle to a sub-page entropy-gated Large Folio (`16 KiB` / `64 KiB` / etc.).
pub struct RamtierFolio {
    inner: CompressedFolio,
}

#[repr(C)]
pub struct RamtierFolioInfo {
    pub folio_bytes: usize,
    pub stored_bytes: usize,
    pub bypass_subpages: usize,
    pub same_subpages: usize,
    pub is_dense: bool,
}

#[repr(C)]
pub struct RamtierStoreStats {
    pub pages_total: usize,
    pub same_pages: usize,
    pub compressed_pages: usize,
    pub dense_recompressed_pages: usize,
    pub bypass_prefilter_pages: usize,
    pub evicted_pages: usize,
    pub raw_bytes: usize,
    pub stored_bytes: usize,
}

/// Classify a 4 KiB page in ~300 ns.
/// Returns: 0 = SAME_OR_ZERO, 1 = COMPRESSIBLE, 2 = INCOMPRESSIBLE, -1 = invalid arguments.
///
/// # Safety
/// `page` must be a valid pointer to at least `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_classify_page_4k(page: *const u8, len: usize) -> i32 {
    if page.is_null() || len < 256 {
        return -1;
    }
    let bytes = unsafe { slice::from_raw_parts(page, len) };
    match fast_classify_page(bytes).class {
        PageClass::SameOrZero => 0,
        PageClass::Compressible => 1,
        PageClass::Incompressible => 2,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ramtier_store_new(use_prefilter: bool) -> *mut RamtierStore {
    Box::into_raw(Box::new(RamtierStore {
        inner: TieredPageStore::new(use_prefilter),
    }))
}

/// # Safety
/// `store` must be null or a pointer previously returned by `ramtier_store_new`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_store_free(store: *mut RamtierStore) {
    if !store.is_null() {
        unsafe {
            drop(Box::from_raw(store));
        }
    }
}

/// Store a 4096-byte page under `page_id`. Returns 0 on success, -1 on invalid pointer.
///
/// # Safety
/// `store` must be valid and `page_4k` must point to 4096 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_store_put(
    store: *mut RamtierStore,
    page_id: u64,
    page_4k: *const u8,
) -> i32 {
    if store.is_null() || page_4k.is_null() {
        return -1;
    }
    let st = unsafe { &mut *store };
    let bytes = unsafe { slice::from_raw_parts(page_4k, STORE_PAGE_SIZE) };
    st.inner.store_page(page_id, bytes);
    0
}

/// Load a 4096-byte page into `out_4k`. Returns 0 on success, -1 on error / not found.
///
/// # Safety
/// `store` must be valid and `out_4k` must point to 4096 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_store_get(
    store: *mut RamtierStore,
    page_id: u64,
    out_4k: *mut u8,
) -> i32 {
    if store.is_null() || out_4k.is_null() {
        return -1;
    }
    let st = unsafe { &mut *store };
    let out = unsafe { slice::from_raw_parts_mut(out_4k, STORE_PAGE_SIZE) };
    if st.inner.load_page(page_id, out).is_ok() {
        0
    } else {
        -1
    }
}

/// Trigger Tier-2 background idle recompression (`LZ4 -> LZ4+Huffman`).
/// Returns total bytes saved across all upgraded pages.
///
/// # Safety
/// `store` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_store_recompress_cold(
    store: *mut RamtierStore,
    min_age_ticks: u64,
) -> u64 {
    if store.is_null() {
        return 0;
    }
    let st = unsafe { &mut *store };
    let (_, bytes_saved) = st.inner.recompress_cold_pages(min_age_ticks);
    bytes_saved as u64
}

/// Evict incompressible-first then coldest LRU pages until `stored_bytes <= max_stored_bytes`.
/// Returns number of evicted pages.
///
/// # Safety
/// `store` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_store_evict_budget(
    store: *mut RamtierStore,
    max_stored_bytes: usize,
) -> usize {
    if store.is_null() {
        return 0;
    }
    let st = unsafe { &mut *store };
    st.inner.evict_to_budget(max_stored_bytes).len()
}

/// Copy current telemetry counters into `out`. Returns 0 on success, -1 on null pointer.
///
/// # Safety
/// `store` and `out` must be valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_store_stats(
    store: *const RamtierStore,
    out: *mut RamtierStoreStats,
) -> i32 {
    if store.is_null() || out.is_null() {
        return -1;
    }
    let st = unsafe { &*store };
    let s = &st.inner.stats;
    unsafe {
        *out = RamtierStoreStats {
            pages_total: s.pages_total,
            same_pages: s.same_pages,
            compressed_pages: s.compressed_pages,
            dense_recompressed_pages: s.dense_recompressed_pages,
            bypass_prefilter_pages: s.bypass_prefilter_pages,
            evicted_pages: s.evicted_pages,
            raw_bytes: s.raw_bytes,
            stored_bytes: s.stored_bytes,
        };
    }
    0
}

/// Compress a Large Folio (positive multiple of 4096 bytes) using sub-page entropy gating.
/// Pass `dense = false` for fast Tier-1 LZ4 or `dense = true` for Tier-2 LZ4 + 10-bit LUT Huffman.
/// Returns NULL on invalid pointer or length.
///
/// # Safety
/// `src` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_folio_compress(
    src: *const u8,
    len: usize,
    dense: bool,
) -> *mut RamtierFolio {
    if src.is_null() || len < STORE_PAGE_SIZE || !len.is_multiple_of(STORE_PAGE_SIZE) {
        return core::ptr::null_mut();
    }
    let bytes = unsafe { slice::from_raw_parts(src, len) };
    let tier = if dense {
        FolioTier::Tier2Dense
    } else {
        FolioTier::Tier1Lz4
    };
    match compress_folio_gated(bytes, tier) {
        Ok(inner) => Box::into_raw(Box::new(RamtierFolio { inner })),
        Err(_) => core::ptr::null_mut(),
    }
}

/// Upgrade a Tier-1 LZ4 folio in-place to Tier-2 LZ4+Huffman without touching bypassed sub-pages.
/// Returns bytes saved (`0` if already dense or no gain).
///
/// # Safety
/// `folio` must be valid or NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_folio_upgrade_dense(folio: *mut RamtierFolio) -> usize {
    if folio.is_null() {
        return 0;
    }
    let f = unsafe { &mut *folio };
    f.inner.upgrade_to_dense()
}

/// Bit-exact decompression of a `RamtierFolio` into `out` (`out_len` must equal `folio_bytes`).
/// Returns 0 on success, -1 on error.
///
/// # Safety
/// `folio` must be valid and `out` must point to `out_len` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_folio_decompress(
    folio: *const RamtierFolio,
    out: *mut u8,
    out_len: usize,
) -> i32 {
    if folio.is_null() || out.is_null() {
        return -1;
    }
    let f = unsafe { &*folio };
    let dst = unsafe { slice::from_raw_parts_mut(out, out_len) };
    if f.inner.decompress(dst).is_ok() {
        0
    } else {
        -1
    }
}

/// Copy Large Folio accounting metadata into `out`. Returns 0 on success, -1 on null pointer.
///
/// # Safety
/// `folio` and `out` must be valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_folio_info(
    folio: *const RamtierFolio,
    out: *mut RamtierFolioInfo,
) -> i32 {
    if folio.is_null() || out.is_null() {
        return -1;
    }
    let f = unsafe { &*folio };
    unsafe {
        *out = RamtierFolioInfo {
            folio_bytes: f.inner.folio_bytes,
            stored_bytes: f.inner.stored_bytes(),
            bypass_subpages: f.inner.bypass_subpage_count(),
            same_subpages: f.inner.same_subpage_count(),
            is_dense: f.inner.payload_is_dense,
        };
    }
    0
}

/// Free a `RamtierFolio` returned by `ramtier_folio_compress`.
///
/// # Safety
/// `folio` must be NULL or previously returned by `ramtier_folio_compress`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ramtier_folio_free(folio: *mut RamtierFolio) {
    if !folio.is_null() {
        unsafe {
            drop(Box::from_raw(folio));
        }
    }
}
