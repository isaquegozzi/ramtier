//! `#![no_std]` + `alloc` 4-tier compressed 4 KiB page store (`TieredPageStore`).
//!
//! Tiers implemented natively inside `ramtier-core`:
//! - **SameByte**: 1-byte zero/uniform page fast path
//! - **Tier 1 (`Compressed`)**: fast LZ4-format raw 4 KiB block compression
//! - **Tier 2 (`CompressedDense`)**: background idle recompression (`LZ4 + Canonical Huffman`)
//! - **Tier 3 (`evict_to_budget`)**: incompressible-first then LRU eviction returning compressed
//!   entries ready for zero-decompress backing storage writeback (`compressed_writeback`).

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::entropy::{PageClass, fast_classify_page};
use crate::huffman::{huffman_compress, huffman_decompress};

pub const STORE_PAGE_SIZE: usize = 4096;
const MAX_COMPRESSED_ACCEPT: usize = 3200;
const MIN_RECOMP_SAVINGS_BYTES: usize = 32;

#[derive(Debug, Clone)]
pub enum StoredPage {
    SameByte(u8),
    Compressed(Box<[u8]>),
    CompressedDense(Box<[u8]>),
    BypassRaw(Box<[u8]>),
}

impl StoredPage {
    pub fn stored_bytes(&self) -> usize {
        match self {
            Self::SameByte(_) => 1,
            Self::Compressed(b) | Self::CompressedDense(b) | Self::BypassRaw(b) => b.len(),
        }
    }

    pub fn is_incompressible(&self) -> bool {
        matches!(self, Self::BypassRaw(_))
    }
}

#[derive(Debug, Clone)]
struct SlotEntry {
    page: StoredPage,
    last_access_tick: u64,
}

#[derive(Debug, Default, Clone)]
pub struct PageStoreStats {
    pub pages_total: usize,
    pub same_pages: usize,
    pub compressed_pages: usize,
    pub dense_recompressed_pages: usize,
    pub bypass_prefilter_pages: usize,
    pub bypass_low_gain_pages: usize,
    pub evicted_pages: usize,
    pub raw_bytes: usize,
    pub stored_bytes: usize,
}

impl PageStoreStats {
    pub fn effective_ratio(&self) -> f64 {
        if self.stored_bytes == 0 {
            return 0.0;
        }
        self.raw_bytes as f64 / self.stored_bytes as f64
    }
}

#[derive(Debug, Default)]
pub struct TieredPageStore {
    slots: BTreeMap<u64, SlotEntry>,
    access_clock: u64,
    pub stats: PageStoreStats,
    pub use_prefilter: bool,
}

impl TieredPageStore {
    pub fn new(use_prefilter: bool) -> Self {
        Self {
            slots: BTreeMap::new(),
            access_clock: 0,
            stats: PageStoreStats::default(),
            use_prefilter,
        }
    }

    pub fn current_tick(&self) -> u64 {
        self.access_clock
    }

    pub fn store_page(&mut self, page_id: u64, page: &[u8]) {
        debug_assert_eq!(page.len(), STORE_PAGE_SIZE);
        self.access_clock = self.access_clock.wrapping_add(1);
        let tick = self.access_clock;

        let entry = if self.use_prefilter {
            match fast_classify_page(page).class {
                PageClass::SameOrZero if page.iter().all(|&b| b == page[0]) => {
                    self.stats.same_pages += 1;
                    StoredPage::SameByte(page[0])
                }
                PageClass::Incompressible => {
                    self.stats.bypass_prefilter_pages += 1;
                    StoredPage::BypassRaw(page.to_vec().into_boxed_slice())
                }
                _ => self.compress_or_bypass(page),
            }
        } else if page.iter().all(|&b| b == page[0]) {
            self.stats.same_pages += 1;
            StoredPage::SameByte(page[0])
        } else {
            self.compress_or_bypass(page)
        };

        let new_stored = entry.stored_bytes();
        if let Some(prev) = self.slots.insert(
            page_id,
            SlotEntry {
                page: entry,
                last_access_tick: tick,
            },
        ) {
            self.stats.stored_bytes = self
                .stats
                .stored_bytes
                .saturating_sub(prev.page.stored_bytes())
                + new_stored;
        } else {
            self.stats.pages_total += 1;
            self.stats.raw_bytes += STORE_PAGE_SIZE;
            self.stats.stored_bytes += new_stored;
        }
    }

    pub fn load_page(&mut self, page_id: u64, out: &mut [u8]) -> Result<(), String> {
        if out.len() != STORE_PAGE_SIZE {
            return Err("output buffer must be 4096 bytes".to_string());
        }
        self.access_clock = self.access_clock.wrapping_add(1);
        let tick = self.access_clock;
        let slot = self
            .slots
            .get_mut(&page_id)
            .ok_or_else(|| format!("page {page_id} not found"))?;
        slot.last_access_tick = tick;
        decode_stored_page(&slot.page, out)
    }

    pub fn remove_page(&mut self, page_id: u64) -> bool {
        if let Some(prev) = self.slots.remove(&page_id) {
            self.stats.pages_total = self.stats.pages_total.saturating_sub(1);
            self.stats.raw_bytes = self.stats.raw_bytes.saturating_sub(STORE_PAGE_SIZE);
            self.stats.stored_bytes = self
                .stats
                .stored_bytes
                .saturating_sub(prev.page.stored_bytes());
            true
        } else {
            false
        }
    }

    /// Tier-2 background idle recompression: upgrades Tier-1 LZ4 pages older than `min_age_ticks`
    /// into denser `LZ4 + Canonical Huffman` (`CompressedDense`) when it saves >= 32 bytes.
    /// Returns `(pages_recompressed, bytes_saved)`.
    pub fn recompress_cold_pages(&mut self, min_age_ticks: u64) -> (usize, usize) {
        let now = self.access_clock;
        let mut upgraded = 0usize;
        let mut bytes_saved = 0usize;

        for slot in self.slots.values_mut() {
            if now.saturating_sub(slot.last_access_tick) < min_age_ticks {
                continue;
            }
            if let StoredPage::Compressed(ref lz4_bytes) = slot.page {
                let dense = huffman_compress(lz4_bytes);
                if dense.len() + MIN_RECOMP_SAVINGS_BYTES <= lz4_bytes.len() {
                    let saved = lz4_bytes.len() - dense.len();
                    slot.page = StoredPage::CompressedDense(dense.into_boxed_slice());
                    self.stats.stored_bytes = self.stats.stored_bytes.saturating_sub(saved);
                    self.stats.dense_recompressed_pages += 1;
                    upgraded += 1;
                    bytes_saved += saved;
                }
            }
        }

        (upgraded, bytes_saved)
    }

    /// Tier-3 budget enforcement: evicts incompressible `BypassRaw` pages first (oldest LRU),
    /// then oldest cold compressed pages, until `stored_bytes <= max_stored_bytes`.
    /// Returns evicted `(page_id, StoredPage)` pairs ready for compressed backing-store writeback.
    pub fn evict_to_budget(&mut self, max_stored_bytes: usize) -> Vec<(u64, StoredPage)> {
        if self.stats.stored_bytes <= max_stored_bytes {
            return Vec::new();
        }

        let mut order: Vec<(bool, u64, u64)> = self
            .slots
            .iter()
            .map(|(&id, s)| (!s.page.is_incompressible(), s.last_access_tick, id))
            .collect();
        // `false` (incompressible) sorts before `true` (compressible), then oldest tick first.
        order.sort_unstable();

        let mut evicted = Vec::new();
        for (_, _, id) in order {
            if self.stats.stored_bytes <= max_stored_bytes {
                break;
            }
            if let Some(slot) = self.slots.remove(&id) {
                self.stats.pages_total = self.stats.pages_total.saturating_sub(1);
                self.stats.raw_bytes = self.stats.raw_bytes.saturating_sub(STORE_PAGE_SIZE);
                self.stats.stored_bytes = self
                    .stats
                    .stored_bytes
                    .saturating_sub(slot.page.stored_bytes());
                self.stats.evicted_pages += 1;
                evicted.push((id, slot.page));
            }
        }
        evicted
    }

    fn compress_or_bypass(&mut self, page: &[u8]) -> StoredPage {
        let compressed = lz_compress_block(page);
        if compressed.len() <= MAX_COMPRESSED_ACCEPT {
            self.stats.compressed_pages += 1;
            StoredPage::Compressed(compressed.into_boxed_slice())
        } else {
            self.stats.bypass_low_gain_pages += 1;
            StoredPage::BypassRaw(page.to_vec().into_boxed_slice())
        }
    }
}

pub fn decode_stored_page(slot: &StoredPage, out: &mut [u8]) -> Result<(), String> {
    match slot {
        StoredPage::SameByte(b) => {
            out.fill(*b);
            Ok(())
        }
        StoredPage::BypassRaw(raw) => {
            out.copy_from_slice(raw);
            Ok(())
        }
        StoredPage::Compressed(comp) => lz_decompress_block(comp, out),
        StoredPage::CompressedDense(dense) => {
            let lz4_bytes = huffman_decompress(dense)?;
            lz_decompress_block(&lz4_bytes, out)
        }
    }
}

/// Pure-Rust `#![no_std]` LZ4-format raw block compressor (zero unsafe, stack-allocated 4K hash table).
pub fn lz_compress_block(input: &[u8]) -> Vec<u8> {
    let len = input.len();
    if len < 13 {
        let mut out = Vec::with_capacity(len + 2);
        emit_literals(&mut out, input, 0);
        return out;
    }
    if len <= 65536 {
        lz_compress_u16(input)
    } else {
        lz_compress_u32(input)
    }
}

fn lz_compress_u16(input: &[u8]) -> Vec<u8> {
    let len = input.len();
    let mut table = [u16::MAX; 4096];
    let mut out = Vec::with_capacity(len / 2 + 16);
    let mut anchor = 0usize;
    let mut pos = 0usize;
    let mflimit = len - 12;
    let matchlimit = len - 5;

    while pos < mflimit {
        let h = hash4(input, pos);
        let candidate = table[h] as usize;
        table[h] = pos as u16;

        if candidate != u16::MAX as usize
            && pos > candidate
            && pos - candidate <= 65535
            && input[candidate..candidate + 4] == input[pos..pos + 4]
        {
            let mut mlen = 4usize;
            while pos + mlen < matchlimit && input[candidate + mlen] == input[pos + mlen] {
                mlen += 1;
            }
            let lit_len = pos - anchor;
            let offset = (pos - candidate) as u16;
            let mlen_minus4 = mlen - 4;

            let token = ((lit_len.min(15) as u8) << 4) | (mlen_minus4.min(15) as u8);
            out.push(token);
            if lit_len >= 15 {
                write_extra_len(&mut out, lit_len - 15);
            }
            out.extend_from_slice(&input[anchor..pos]);
            out.extend_from_slice(&offset.to_le_bytes());
            if mlen_minus4 >= 15 {
                write_extra_len(&mut out, mlen_minus4 - 15);
            }

            pos += mlen;
            anchor = pos;
            if pos < mflimit {
                let prev_h = hash4(input, pos - 2);
                table[prev_h] = (pos - 2) as u16;
            }
        } else {
            pos += 1;
        }
    }

    emit_literals(&mut out, &input[anchor..], 0);
    out
}

fn lz_compress_u32(input: &[u8]) -> Vec<u8> {
    let len = input.len();
    let mut table = [u32::MAX; 4096];
    let mut out = Vec::with_capacity(len / 2 + 16);
    let mut anchor = 0usize;
    let mut pos = 0usize;
    let mflimit = len - 12;
    let matchlimit = len - 5;

    while pos < mflimit {
        let h = hash4(input, pos);
        let candidate = table[h] as usize;
        table[h] = pos as u32;

        if candidate != u32::MAX as usize
            && pos > candidate
            && pos - candidate <= 65535
            && input[candidate..candidate + 4] == input[pos..pos + 4]
        {
            let mut mlen = 4usize;
            while pos + mlen < matchlimit && input[candidate + mlen] == input[pos + mlen] {
                mlen += 1;
            }
            let lit_len = pos - anchor;
            let offset = (pos - candidate) as u16;
            let mlen_minus4 = mlen - 4;

            let token = ((lit_len.min(15) as u8) << 4) | (mlen_minus4.min(15) as u8);
            out.push(token);
            if lit_len >= 15 {
                write_extra_len(&mut out, lit_len - 15);
            }
            out.extend_from_slice(&input[anchor..pos]);
            out.extend_from_slice(&offset.to_le_bytes());
            if mlen_minus4 >= 15 {
                write_extra_len(&mut out, mlen_minus4 - 15);
            }

            pos += mlen;
            anchor = pos;
            if pos < mflimit {
                let prev_h = hash4(input, pos - 2);
                table[prev_h] = (pos - 2) as u32;
            }
        } else {
            pos += 1;
        }
    }

    emit_literals(&mut out, &input[anchor..], 0);
    out
}

/// Pure-Rust `#![no_std]` LZ4-format raw block decompressor (bounds-checked, zero unsafe).
pub fn lz_decompress_block(src: &[u8], dst: &mut [u8]) -> Result<(), String> {
    let mut si = 0usize;
    let mut di = 0usize;

    while si < src.len() {
        let token = src[si];
        si += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                if si >= src.len() {
                    return Err("truncated literal length".to_string());
                }
                let b = src[si] as usize;
                si += 1;
                lit_len += b;
                if b != 255 {
                    break;
                }
            }
        }

        if si + lit_len > src.len() || di + lit_len > dst.len() {
            return Err("literal slice out of bounds".to_string());
        }
        dst[di..di + lit_len].copy_from_slice(&src[si..si + lit_len]);
        si += lit_len;
        di += lit_len;

        if si >= src.len() {
            break;
        }

        if si + 2 > src.len() {
            return Err("truncated match offset".to_string());
        }
        let offset = u16::from_le_bytes([src[si], src[si + 1]]) as usize;
        si += 2;
        if offset == 0 || offset > di {
            return Err("invalid match offset".to_string());
        }

        let mut mlen = ((token & 0x0F) as usize) + 4;
        if (token & 0x0F) == 15 {
            loop {
                if si >= src.len() {
                    return Err("truncated match length".to_string());
                }
                let b = src[si] as usize;
                si += 1;
                mlen += b;
                if b != 255 {
                    break;
                }
            }
        }

        if di + mlen > dst.len() {
            return Err("match overflows destination".to_string());
        }
        for _ in 0..mlen {
            let b = dst[di - offset];
            dst[di] = b;
            di += 1;
        }
    }

    if di != dst.len() {
        return Err(format!("decompressed {} bytes, expected {}", di, dst.len()));
    }
    Ok(())
}

#[inline]
fn hash4(buf: &[u8], pos: usize) -> usize {
    let v = u32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]);
    ((v.wrapping_mul(2654435761)) >> 20) as usize
}

#[inline]
fn write_extra_len(out: &mut Vec<u8>, mut rem: usize) {
    while rem >= 255 {
        out.push(255);
        rem -= 255;
    }
    out.push(rem as u8);
}

#[inline]
fn emit_literals(out: &mut Vec<u8>, lits: &[u8], match_nib: u8) {
    let lit_len = lits.len();
    out.push(((lit_len.min(15) as u8) << 4) | (match_nib & 0x0F));
    if lit_len >= 15 {
        write_extra_len(out, lit_len - 15);
    }
    out.extend_from_slice(lits);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_tier1_tier2_recompress_and_incompressible_first_eviction() {
        let mut store = TieredPageStore::new(true);

        let zero = [0u8; STORE_PAGE_SIZE];
        let mut browser = [0u8; STORE_PAGE_SIZE];
        let words: [&[u8]; 4] = [
            b"{\"class\":\"flex-col\",\"node\":\"div\",\"id\":\"",
            b"\",\"style\":\"padding:8px;color:#cdd6f4\",\"tab\":",
            b",\"href\":\"https://github.com/omacom/omarchy\",\"k\":\"",
            b"\"},{\"children\":[null],\"state\":\"idle\",\"h\":\"",
        ];
        let mut pos = 0;
        let mut x = 0x1234_5678_9ABC_DEF0u64;
        let mut w_i = 0;
        while pos < STORE_PAGE_SIZE {
            let w = words[w_i & 3];
            w_i += 1;
            let take = w.len().min(STORE_PAGE_SIZE - pos);
            browser[pos..pos + take].copy_from_slice(&w[..take]);
            pos += take;
            if pos + 8 <= STORE_PAGE_SIZE {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                for b in x.to_le_bytes() {
                    if pos < STORE_PAGE_SIZE {
                        browser[pos] = b'a' + (b % 16);
                        pos += 1;
                    }
                }
            }
        }

        let mut rand_page = [0u8; STORE_PAGE_SIZE];
        for chunk in rand_page.as_chunks_mut::<8>().0 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            chunk.copy_from_slice(&x.to_le_bytes());
        }

        store.store_page(1, &zero);
        store.store_page(2, &browser);
        store.store_page(3, &rand_page);
        let bytes_before_recomp = store.stats.stored_bytes;

        let (upgraded, saved) = store.recompress_cold_pages(0);
        assert_eq!(upgraded, 1);
        assert!(
            saved > 100,
            "expected meaningful tier2 savings, got {saved}"
        );
        assert!(store.stats.stored_bytes < bytes_before_recomp);

        let mut out = [0u8; STORE_PAGE_SIZE];
        store.load_page(1, &mut out).unwrap();
        assert_eq!(out, zero);
        store.load_page(2, &mut out).unwrap();
        assert_eq!(out, browser);
        store.load_page(3, &mut out).unwrap();
        assert_eq!(out, rand_page);

        // Evicting down to 2500 bytes MUST evict incompressible page 3 first, keeping page 1 & 2!
        let evicted = store.evict_to_budget(2500);
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].0, 3);
        assert!(store.load_page(2, &mut out).is_ok());
        assert_eq!(out, browser);
    }

    #[test]
    fn large_folio_64k_and_128k_lz_plus_huffman_roundtrip() {
        for folio_size in [16384usize, 65536usize, 131072usize] {
            let mut src = alloc::vec![0u8; folio_size];
            let pattern = b"{\"node\":\"section\",\"style\":\"padding:8px;\",\"tab\":";
            let mut pos = 0;
            let mut idx = 0u32;
            while pos < folio_size {
                let take = pattern.len().min(folio_size - pos);
                src[pos..pos + take].copy_from_slice(&pattern[..take]);
                pos += take;
                if pos + 4 <= folio_size {
                    src[pos..pos + 4].copy_from_slice(&idx.to_le_bytes());
                    pos += 4;
                    idx = idx.wrapping_add(1);
                }
            }

            let lz = lz_compress_block(&src);
            assert!(
                lz.len() < src.len() / 2,
                "folio {folio_size} should compress well in LZ4"
            );
            let dense = huffman_compress(&lz);
            let un_huff = huffman_decompress(&dense).expect("huffman decode");
            assert_eq!(un_huff, lz);

            let mut out = alloc::vec![0u8; folio_size];
            lz_decompress_block(&un_huff, &mut out).expect("lz4 decode");
            assert_eq!(out, src);
        }
    }
}
