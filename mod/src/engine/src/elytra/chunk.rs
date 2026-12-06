// baritone-rs engine: a column of the world as a bit octree of solid blocks, 384 blocks tall, as the elytra pathfinder reads it. Ported from
// upstream's `Chunk` (the layout of nether-pathfinder's `Chunk.h`). LGPL-3.0-or-later, see lib.rs.
use std::sync::Arc;

pub const HEIGHT: usize = 384;
pub const SECTIONS: usize = HEIGHT / 16;
const SECTION_LONGS: usize = 64; // 512 bytes
const X8_LONGS: usize = 8;

/// The size of the cube a ray or a node looks at: 1, 2, 4, 8 or 16 blocks wide.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Size {
    X1,
    X2,
    X4,
    X8,
    X16,
}

impl Size {
    pub fn shift(self) -> i32 {
        self as i32
    }
    pub fn width(self) -> i32 {
        1 << (self as i32)
    }
    pub fn smaller(self) -> Size {
        match self {
            Size::X2 => Size::X1,
            Size::X4 => Size::X2,
            Size::X8 => Size::X4,
            Size::X16 => Size::X8,
            Size::X1 => panic!("nothing is smaller than X1"),
        }
    }
    pub fn larger(self) -> Size {
        match self {
            Size::X1 => Size::X2,
            Size::X2 => Size::X4,
            Size::X4 => Size::X8,
            Size::X8 => Size::X16,
            Size::X16 => panic!("nothing is larger than X16"),
        }
    }
}

/// One chunk. `Chunk::air()` and `Chunk::solid()` are shared and read only.
#[derive(Clone)]
pub struct Chunk {
    sections: Vec<Option<Box<[u64; SECTION_LONGS]>>>,
    filled: [u8; SECTIONS],
    shared: bool,
}

fn x8_index(x: i32, y: i32, z: i32) -> usize {
    (((x & 8) >> 1) | ((y & 8) >> 2) | ((z & 8) >> 3)) as usize
}
fn x4_index(x: i32, y: i32, z: i32) -> usize {
    ((x & 4) | ((y & 4) >> 1) | ((z & 4) >> 2)) as usize
}
fn x2_index(x: i32, y: i32, z: i32) -> usize {
    (((x & 2) << 1) | (y & 2) | ((z & 2) >> 1)) as usize
}
fn bit_index(x: i32, y: i32, z: i32) -> u32 {
    (((x & 1) << 2) | ((y & 1) << 1) | (z & 1)) as u32
}
fn x2_offset(x: i32, y: i32, z: i32) -> usize {
    x8_index(x, y, z) * 64 + x4_index(x, y, z) * 8 + x2_index(x, y, z)
}
fn byte_at(section: &[u64; SECTION_LONGS], off: usize) -> u8 {
    (section[off >> 3] >> ((off & 7) << 3)) as u8
}

impl Chunk {
    pub fn new() -> Chunk {
        Chunk { sections: vec![None; SECTIONS], filled: [0; SECTIONS], shared: false }
    }

    /// The chunk with nothing in it.
    pub fn air() -> Arc<Chunk> {
        let mut c = Chunk::new();
        c.shared = true;
        Arc::new(c)
    }

    /// The chunk of solid blocks, all the way up.
    pub fn solid() -> Arc<Chunk> {
        let mut c = Chunk::new();
        c.shared = true;
        for i in 0..SECTIONS {
            c.sections[i] = Some(Box::new([u64::MAX; SECTION_LONGS]));
            c.filled[i] = 0xFF;
        }
        Arc::new(c)
    }

    pub(crate) fn section(&self, y: i32) -> Option<&[u64; SECTION_LONGS]> {
        let i = y >> 4;
        if (0..SECTIONS as i32).contains(&i) {
            self.sections[i as usize].as_deref()
        } else {
            None
        }
    }

    pub(crate) fn filled(&self, y: i32) -> u8 {
        let i = y >> 4;
        if (0..SECTIONS as i32).contains(&i) {
            self.filled[i as usize]
        } else {
            0
        }
    }

    pub fn is_solid(&self, x: i32, y: i32, z: i32) -> bool {
        match &self.sections[(y >> 4) as usize] {
            None => false,
            Some(s) => {
                let off = x2_offset(x, y, z);
                (s[off >> 3] >> (((off & 7) << 3) as u32 + bit_index(x, y, z))) & 1 != 0
            }
        }
    }

    pub fn set_block(&mut self, x: i32, y: i32, z: i32, solid: bool) {
        assert!(!self.shared, "the shared air and solid chunks are read only");
        let si = (y >> 4) as usize;
        if self.sections[si].is_none() {
            if !solid {
                return;
            }
            self.sections[si] = Some(Box::new([0; SECTION_LONGS]));
        }
        let s = self.sections[si].as_mut().unwrap();
        let off = x2_offset(x, y, z);
        let mask = 1u64 << (((off & 7) << 3) as u32 + bit_index(x, y, z));
        let x8 = x8_index(x, y, z);
        if solid {
            self.filled[si] |= 1 << x8;
            s[off >> 3] |= mask;
        } else {
            s[off >> 3] &= !mask;
            if s[x8 * X8_LONGS..(x8 + 1) * X8_LONGS].iter().all(|v| *v == 0) {
                self.filled[si] &= !(1 << x8);
            }
        }
    }

    pub fn fill_section(&mut self, section: usize, solid: bool) {
        assert!(!self.shared, "the shared air and solid chunks are read only");
        if !solid {
            self.filled[section] = 0;
            self.sections[section] = None;
        } else {
            self.filled[section] = 0xFF;
            self.sections[section] = Some(Box::new([u64::MAX; SECTION_LONGS]));
        }
    }

    pub fn is_empty(&self, size: Size, x: i32, y: i32, z: i32) -> bool {
        match size {
            Size::X1 => !self.is_solid(x, y, z),
            Size::X2 => self.is_empty_x2(x, y, z),
            Size::X4 => self.is_empty_x4(x, y, z),
            Size::X8 => self.is_empty_x8(x, y, z),
            Size::X16 => self.is_empty_x16(y),
        }
    }

    pub fn is_empty_x16(&self, y: i32) -> bool {
        self.filled[(y >> 4) as usize] == 0
    }

    pub fn is_empty_x8(&self, x: i32, y: i32, z: i32) -> bool {
        self.filled[(y >> 4) as usize] & (1 << x8_index(x, y, z)) == 0
    }

    pub fn is_empty_x4(&self, x: i32, y: i32, z: i32) -> bool {
        match &self.sections[(y >> 4) as usize] {
            None => true,
            Some(s) => s[x8_index(x, y, z) * X8_LONGS + x4_index(x, y, z)] == 0,
        }
    }

    pub fn is_empty_x2(&self, x: i32, y: i32, z: i32) -> bool {
        match &self.sections[(y >> 4) as usize] {
            None => true,
            Some(s) => byte_at(s, x2_offset(x, y, z)) == 0,
        }
    }

    /// The bits as bytes, little endian, as the native library hashed them.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = vec![0u8; SECTIONS * SECTION_LONGS * 8];
        for (i, s) in self.sections.iter().enumerate() {
            if let Some(s) = s {
                for (j, v) in s.iter().enumerate() {
                    let at = (i * SECTION_LONGS + j) * 8;
                    out[at..at + 8].copy_from_slice(&v.to_le_bytes());
                }
            }
        }
        out
    }
}

impl Default for Chunk {
    fn default() -> Chunk {
        Chunk::new()
    }
}
