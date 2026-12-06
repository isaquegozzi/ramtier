//! `#![no_std]` + `alloc` 4 KiB tiered compressed page store and LZ4-block codec.
//!
//! Uses `alloc::collections::BTreeMap` (requiring zero OS hash randomness) and `#![forbid(unsafe_code)]`,
//! making it directly portable to Redox OS schemes, FreeBSD Rust prototypes, and embedded targets.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::entropy::{PageClass, fast_classify_page};

pub const STORE_PAGE_SIZE: usize = 4096;
const MAX_COMPRESSED_ACCEPT: usize = 3200;

#[derive(Debug, Clone)]
pub enum StoredPage {
    SameByte(u8),
    Compressed(Box<[u8]>),
    BypassRaw(Box<[u8]>),
}

impl StoredPage {
    pub fn stored_bytes(&self) -> usize {
        match self {
            Self::SameByte(_) => 1,
            Self::Compressed(b) | Self::BypassRaw(b) => b.len(),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct PageStoreStats {
    pub pages_total: usize,
    pub same_pages: usize,
    pub compressed_pages: usize,
    pub bypass_prefilter_pages: usize,
    pub bypass_low_gain_pages: usize,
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
    slots: BTreeMap<u64, StoredPage>,
    pub stats: PageStoreStats,
    pub use_prefilter: bool,
}

impl TieredPageStore {
    pub fn new(use_prefilter: bool) -> Self {
        Self {
            slots: BTreeMap::new(),
            stats: PageStoreStats::default(),
            use_prefilter,
        }
    }

    pub fn store_page(&mut self, page_id: u64, page: &[u8]) {
        debug_assert_eq!(page.len(), STORE_PAGE_SIZE);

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
        if let Some(prev) = self.slots.insert(page_id, entry) {
            self.stats.stored_bytes =
                self.stats.stored_bytes.saturating_sub(prev.stored_bytes()) + new_stored;
        } else {
            self.stats.pages_total += 1;
            self.stats.raw_bytes += STORE_PAGE_SIZE;
            self.stats.stored_bytes += new_stored;
        }
    }

    pub fn load_page(&self, page_id: u64, out: &mut [u8]) -> Result<(), String> {
        if out.len() != STORE_PAGE_SIZE {
            return Err("output buffer must be 4096 bytes".to_string());
        }
        let slot = self
            .slots
            .get(&page_id)
            .ok_or_else(|| format!("page {page_id} not found"))?;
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
        }
    }

    pub fn remove_page(&mut self, page_id: u64) -> bool {
        if let Some(prev) = self.slots.remove(&page_id) {
            self.stats.pages_total = self.stats.pages_total.saturating_sub(1);
            self.stats.raw_bytes = self.stats.raw_bytes.saturating_sub(STORE_PAGE_SIZE);
            self.stats.stored_bytes = self.stats.stored_bytes.saturating_sub(prev.stored_bytes());
            true
        } else {
            false
        }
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

/// Pure-Rust `#![no_std]` LZ4-format raw block compressor (zero unsafe, stack-allocated 4K hash table).
pub fn lz_compress_block(input: &[u8]) -> Vec<u8> {
    let len = input.len();
    if len < 13 {
        let mut out = Vec::with_capacity(len + 2);
        emit_literals(&mut out, input, 0);
        return out;
    }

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
    fn roundtrips_and_evicts_pages_bit_exact() {
        let mut store = TieredPageStore::new(true);

        let zero = [0u8; STORE_PAGE_SIZE];
        let mut text = [0u8; STORE_PAGE_SIZE];
        let pat = b"{\"workspace\":1,\"window\":\"chromium\",\"tier\":\"compressed\"}\n";
        for (i, b) in text.iter_mut().enumerate() {
            *b = pat[i % pat.len()];
        }
        let mut rand_page = [0u8; STORE_PAGE_SIZE];
        let mut x = 0x1234_5678_9ABC_DEF0u64;
        for chunk in rand_page.as_chunks_mut::<8>().0 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            chunk.copy_from_slice(&x.to_le_bytes());
        }

        store.store_page(1, &zero);
        store.store_page(2, &text);
        store.store_page(3, &rand_page);

        assert_eq!(store.stats.same_pages, 1);
        assert_eq!(store.stats.compressed_pages, 1);
        assert_eq!(store.stats.bypass_prefilter_pages, 1);

        let mut out = [0u8; STORE_PAGE_SIZE];
        store.load_page(1, &mut out).unwrap();
        assert_eq!(out, zero);
        store.load_page(2, &mut out).unwrap();
        assert_eq!(out, text);
        store.load_page(3, &mut out).unwrap();
        assert_eq!(out, rand_page);

        assert!(store.remove_page(2));
        assert_eq!(store.stats.pages_total, 2);
        assert!(store.load_page(2, &mut out).is_err());
    }
}
