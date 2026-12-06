//! Fast-reject 4 KiB page compressibility pre-filter (`#![no_std]`, zero heap allocation).
//!
//! Classifies a 4 KiB page in ~300 ns by inspecting 256 strided byte probes (distinct byte
//! count via a 256-bit bitmap + zero count + adjacent repeat count), catching incompressible
//! AI tensors, encrypted blocks, and compressed media before calling a compressor.

pub const PAGE_SIZE: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageClass {
    /// Zero or near-zero page (same-page / trivial RLE).
    SameOrZero,
    /// Structured text, DOM, AST, or sparse pointers — high compression yield.
    Compressible,
    /// High-entropy media, encrypted data, or quantized AI weights — skip compression.
    Incompressible,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageEstimate {
    pub class: PageClass,
    pub distinct_bytes: u16,
    pub zero_count: u16,
    pub repeat_hits: u16,
}

/// Inspect 256 strided bytes (every 16th byte = 6.25% of a 4 KiB page) with zero heap allocation.
#[inline]
pub fn fast_classify_page(page: &[u8]) -> PageEstimate {
    if page.len() < 256 {
        return PageEstimate {
            class: PageClass::Compressible,
            distinct_bytes: 0,
            zero_count: 0,
            repeat_hits: 0,
        };
    }

    let mut seen = [0u64; 4];
    let mut zero_count = 0u16;
    let mut repeat_hits = 0u16;

    let step = (page.len() / 256).max(1);
    let mut idx = 0usize;
    let mut probes = 0usize;
    while probes < 256 && idx < page.len() {
        let b = page[idx];
        let word = (b >> 6) as usize;
        let bit = 1u64 << (b & 63);
        seen[word] |= bit;

        if b == 0 {
            zero_count += 1;
        }
        if idx + 1 < page.len() && page[idx + 1] == b {
            repeat_hits += 1;
        }
        idx += step;
        probes += 1;
    }

    let distinct_bytes =
        (seen[0].count_ones() + seen[1].count_ones() + seen[2].count_ones() + seen[3].count_ones())
            as u16;

    let class = if zero_count >= 250 || distinct_bytes <= 2 {
        PageClass::SameOrZero
    } else if distinct_bytes >= 135 && zero_count < 24 && repeat_hits < 24 {
        PageClass::Incompressible
    } else {
        PageClass::Compressible
    };

    PageEstimate {
        class,
        distinct_bytes,
        zero_count,
        repeat_hits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_zero_text_random_and_header_random_pages() {
        let zero = [0u8; PAGE_SIZE];
        assert_eq!(fast_classify_page(&zero).class, PageClass::SameOrZero);

        let mut text = [0u8; PAGE_SIZE];
        let sample = b"{\"node\":\"div\",\"class\":\"flex\",\"text\":\"ramtier adaptive test\"}\n";
        for (i, b) in text.iter_mut().enumerate() {
            *b = sample[i % sample.len()];
        }
        assert_eq!(fast_classify_page(&text).class, PageClass::Compressible);

        let mut rand_page = [0u8; PAGE_SIZE];
        let mut x = 0xDEAD_BEEF_CAFE_BABEu64;
        for chunk in rand_page.as_chunks_mut::<8>().0 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            chunk.copy_from_slice(&x.to_le_bytes());
        }
        let est = fast_classify_page(&rand_page);
        assert_eq!(est.class, PageClass::Incompressible);
        assert!(est.distinct_bytes >= 135 && est.zero_count < 24 && est.repeat_hits < 24);

        let mut header_rand = rand_page;
        header_rand[..128].fill(0x20);
        assert_eq!(
            fast_classify_page(&header_rand).class,
            PageClass::Incompressible
        );
    }
}
