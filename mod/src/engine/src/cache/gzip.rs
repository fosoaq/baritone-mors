// baritone-rs engine: gzip with its own deflate. Written for this project. LGPL-3.0-or-later, see lib.rs.
// (Mors: miniz_oxide is gone, so the engine has no dependency. Writing makes one fixed-Huffman block with greedy matches,
// reading does the full inflate, so upstream's compressed region files still load.)
//
// Upstream's region files are `GZIPOutputStream` streams: a ten byte header, a raw deflate stream, the CRC-32 and the size of the data. This reads any
// gzip member (the optional header fields are skipped) and writes the plain header Java writes.

fn crc_table() -> &'static [u32; 256] {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *slot = c;
        }
        t
    })
}

/// CRC-32 (IEEE), as gzip writes it.
pub fn crc32(data: &[u8]) -> u32 {
    let t = crc_table();
    let mut c = 0xFFFF_FFFFu32;
    for b in data {
        c = t[((c ^ u32::from(*b)) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

struct BitWriter {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl BitWriter {
    /// `n` bits of `v`, least significant first (deflate's order for everything but Huffman codes).
    fn put(&mut self, v: u32, n: u32) {
        self.acc |= v << self.n;
        self.n += n;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    /// A Huffman code of `n` bits: most significant bit first.
    fn code(&mut self, v: u32, n: u32) {
        let mut r = 0;
        for i in 0..n {
            r |= ((v >> i) & 1) << (n - 1 - i);
        }
        self.put(r, n);
    }

    fn literal(&mut self, sym: u32) {
        match sym {
            0..=143 => self.code(0x30 + sym, 8),
            144..=255 => self.code(0x190 + sym - 144, 9),
            256..=279 => self.code(sym - 256, 7),
            _ => self.code(0xC0 + sym - 280, 8),
        }
    }
}

const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

/// Deflate with one fixed-Huffman block and greedy matches found through a hash of three bytes: small and
/// quick, and the region files (long runs of one block) shrink a lot.
fn deflate(data: &[u8]) -> Vec<u8> {
    let mut w = BitWriter { out: Vec::with_capacity(data.len() / 4 + 16), acc: 0, n: 0 };
    w.put(1, 1);
    w.put(1, 2);
    let mut head = vec![usize::MAX; 1 << 15];
    let hash = |i: usize| ((usize::from(data[i]) << 10) ^ (usize::from(data[i + 1]) << 5) ^ usize::from(data[i + 2])) & 0x7fff;
    let mut i = 0;
    while i < data.len() {
        let mut best = (0usize, 0usize);
        if i + 3 <= data.len() {
            let h = hash(i);
            let c = head[h];
            head[h] = i;
            if c != usize::MAX && i - c <= 32768 {
                let max = (data.len() - i).min(258);
                let mut l = 0;
                while l < max && data[c + l] == data[i + l] {
                    l += 1;
                }
                if l >= 3 {
                    best = (l, i - c);
                }
            }
        }
        if best.0 >= 3 {
            let (len, dist) = best;
            let s = (0..29).rev().find(|&s| usize::from(LEN_BASE[s]) <= len).unwrap_or(0);
            w.literal(257 + s as u32);
            w.put((len - usize::from(LEN_BASE[s])) as u32, u32::from(LEN_EXTRA[s]));
            let d = (0..30).rev().find(|&d| usize::from(DIST_BASE[d]) <= dist).unwrap_or(0);
            w.code(d as u32, 5);
            w.put((dist - usize::from(DIST_BASE[d])) as u32, u32::from(DIST_EXTRA[d]));
            for k in 1..len {
                if i + k + 3 <= data.len() {
                    head[hash(i + k)] = i + k;
                }
            }
            i += len;
        } else {
            w.literal(u32::from(data[i]));
            i += 1;
        }
    }
    w.literal(256);
    if w.n > 0 {
        w.out.push(w.acc as u8);
    }
    w.out
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    bit: u32,
}

impl Bits<'_> {
    fn take(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..n {
            let byte = *self.data.get(self.at).ok_or("truncated deflate data")?;
            v |= u32::from((byte >> self.bit) & 1) << i;
            self.bit += 1;
            if self.bit == 8 {
                self.bit = 0;
                self.at += 1;
            }
        }
        Ok(v)
    }
}

/// A canonical Huffman code: how many codes of each length, and the symbols in code order.
struct Huffman {
    count: [u16; 16],
    symbol: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Huffman {
        let mut count = [0u16; 16];
        for &l in lengths {
            count[usize::from(l)] += 1;
        }
        count[0] = 0;
        let mut offs = [0u16; 16];
        for i in 1..16 {
            offs[i] = offs[i - 1] + count[i - 1];
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbol[usize::from(offs[usize::from(l)])] = s as u16;
                offs[usize::from(l)] += 1;
            }
        }
        Huffman { count, symbol }
    }

    fn decode(&self, bits: &mut Bits<'_>) -> Result<u16, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= bits.take(1)? as i32;
            let count = i32::from(self.count[len]);
            if code - count < first {
                return self.symbol.get((index + (code - first)) as usize).copied().ok_or_else(|| "bad deflate code".to_string());
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("bad deflate code".to_string())
    }
}

/// Raw deflate (RFC 1951), at most `limit` bytes out.
fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let mut bits = Bits { data, at: 0, bit: 0 };
    let mut out: Vec<u8> = Vec::new();
    loop {
        let last = bits.take(1)? == 1;
        match bits.take(2)? {
            0 => {
                if bits.bit != 0 {
                    bits.bit = 0;
                    bits.at += 1;
                }
                let head = data.get(bits.at..bits.at + 4).ok_or("truncated deflate data")?;
                let n = usize::from(head[0]) | usize::from(head[1]) << 8;
                if head[2] != !head[0] || head[3] != !head[1] {
                    return Err("bad stored block".to_string());
                }
                bits.at += 4;
                out.extend_from_slice(data.get(bits.at..bits.at + n).ok_or("truncated deflate data")?);
                bits.at += n;
            }
            kind @ (1 | 2) => {
                let (lit, dist) = if kind == 1 {
                    let mut l = [8u8; 288];
                    l[144..256].fill(9);
                    l[256..280].fill(7);
                    (Huffman::new(&l), Huffman::new(&[5u8; 30]))
                } else {
                    let (nlen, ndist, ncode) = (bits.take(5)? as usize + 257, bits.take(5)? as usize + 1, bits.take(4)? as usize + 4);
                    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                    let mut lengths = [0u8; 19];
                    for &o in ORDER.iter().take(ncode) {
                        lengths[o] = bits.take(3)? as u8;
                    }
                    let code = Huffman::new(&lengths);
                    let mut all = vec![0u8; nlen + ndist];
                    let mut i = 0;
                    while i < nlen + ndist {
                        let sym = code.decode(&mut bits)?;
                        match sym {
                            0..=15 => {
                                all[i] = sym as u8;
                                i += 1;
                            }
                            _ => {
                                let (value, rep) = match sym {
                                    16 => (*all.get(i.wrapping_sub(1)).ok_or("bad deflate lengths")?, 3 + bits.take(2)? as usize),
                                    17 => (0, 3 + bits.take(3)? as usize),
                                    _ => (0, 11 + bits.take(7)? as usize),
                                };
                                if i + rep > nlen + ndist {
                                    return Err("bad deflate lengths".to_string());
                                }
                                all[i..i + rep].fill(value);
                                i += rep;
                            }
                        }
                    }
                    (Huffman::new(&all[..nlen]), Huffman::new(&all[nlen..]))
                };
                loop {
                    let sym = usize::from(lit.decode(&mut bits)?);
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let s = sym - 257;
                        if s >= 29 {
                            return Err("bad deflate length".to_string());
                        }
                        let len = usize::from(LEN_BASE[s]) + bits.take(u32::from(LEN_EXTRA[s]))? as usize;
                        let d = usize::from(dist.decode(&mut bits)?);
                        if d >= 30 {
                            return Err("bad deflate distance".to_string());
                        }
                        let back = usize::from(DIST_BASE[d]) + bits.take(u32::from(DIST_EXTRA[d]))? as usize;
                        if back > out.len() {
                            return Err("bad deflate distance".to_string());
                        }
                        for _ in 0..len {
                            out.push(out[out.len() - back]);
                        }
                    }
                    if out.len() > limit {
                        return Err("deflate data over the limit".to_string());
                    }
                }
            }
            _ => return Err("bad deflate block".to_string()),
        }
        if out.len() > limit {
            return Err("deflate data over the limit".to_string());
        }
        if last {
            return Ok(out);
        }
    }
}

/// A gzip member holding `data`.
pub fn compress(data: &[u8], level: u8) -> Vec<u8> {
    let _ = level;
    let body = deflate(data);
    let mut out = Vec::with_capacity(body.len() + 18);
    out.extend_from_slice(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

/// The data of a gzip member, at most `limit` bytes of it. An error says what is wrong with the file.
pub fn decompress(bytes: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    if bytes.len() < 18 || bytes[0] != 0x1f || bytes[1] != 0x8b {
        return Err("not a gzip file".to_string());
    }
    if bytes[2] != 8 {
        return Err("unknown gzip compression method".to_string());
    }
    let flags = bytes[3];
    let mut at = 10usize;
    let need = |at: usize, n: usize| if at + n <= bytes.len() { Ok(()) } else { Err("truncated gzip header".to_string()) };
    if flags & 4 != 0 {
        need(at, 2)?;
        let n = usize::from(bytes[at]) | usize::from(bytes[at + 1]) << 8;
        at += 2;
        need(at, n)?;
        at += n;
    }
    for bit in [8u8, 16] {
        if flags & bit != 0 {
            while at < bytes.len() && bytes[at] != 0 {
                at += 1;
            }
            at += 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    if at + 8 > bytes.len() {
        return Err("truncated gzip file".to_string());
    }
    let body = &bytes[at..bytes.len() - 8];
    let data = inflate(body, limit)?;
    let tail = &bytes[bytes.len() - 8..];
    let crc = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]);
    let size = u32::from_le_bytes([tail[4], tail[5], tail[6], tail[7]]);
    if crc != crc32(&data) || size != data.len() as u32 {
        return Err("gzip checksum mismatch".to_string());
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_reads_what_a_real_deflater_wrote() {
        // `gzip.compress(b"hello hello hello hello", 9)` from Python (a fixed-Huffman block with a back reference).
        let z = [31u8, 139, 8, 0, 0, 0, 0, 0, 2, 255, 203, 72, 205, 201, 201, 87, 200, 64, 39, 1, 227, 81, 61, 141, 23, 0, 0, 0];
        assert_eq!(decompress(&z, 1 << 10).unwrap(), b"hello hello hello hello");
    }

    #[test]
    fn it_reads_a_dynamic_huffman_file() {
        let data: Vec<u8> = (0..30000usize).map(|i| ((i * 7 + i / 13) % 251) as u8).chain(b"hello hello hello hello".iter().copied().cycle().take(23 * 50)).collect();
        let z = include_bytes!("gz_fixture.gz");
        assert_eq!(decompress(z, 1 << 20).unwrap(), data);
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn it_round_trips_and_rejects_damage() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let z = compress(&data, 6);
        assert!(z.len() < data.len() / 4);
        assert_eq!(decompress(&z, 1 << 20).unwrap(), data);
        let mut bad = z.clone();
        let mid = bad.len() / 2;
        bad[mid] ^= 0x55;
        assert!(decompress(&bad, 1 << 20).is_err());
        assert!(decompress(&z[..z.len() - 3], 1 << 20).is_err());
        assert!(decompress(&z, 100).is_err(), "the limit holds");
        assert!(decompress(b"plain text, not gzip at all", 100).is_err());
    }

    #[test]
    fn it_reads_a_member_from_another_encoder() {
        // gzip of "hello" as zlib's gzip writes it: header, a fixed Huffman block, the crc and the size
        let z: [u8; 25] = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00, 0x86, 0xa6, 0x10, 0x36, 5, 0, 0, 0];
        assert_eq!(decompress(&z, 100).unwrap(), b"hello");
    }
}
