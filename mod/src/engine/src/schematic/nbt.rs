// baritone-rs engine: a small NBT reader for the schematic files. Written for this project from the public format description.
// LGPL-3.0-or-later, see lib.rs.
use std::collections::BTreeMap;

/// One NBT tag. Floats are kept as bits-free doubles: schematics never read them.
#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(Vec<Tag>),
    Compound(BTreeMap<String, Tag>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    /// A compound's child.
    pub fn get(&self, key: &str) -> Option<&Tag> {
        match self {
            Tag::Compound(m) => m.get(key),
            _ => None,
        }
    }

    /// Like Minecraft's getInt: any integer tag as an `i32`, 0 when it is not one.
    pub fn int(&self, key: &str) -> i32 {
        match self.get(key) {
            Some(Tag::Int(v)) => *v,
            Some(Tag::Short(v)) => i32::from(*v),
            Some(Tag::Byte(v)) => i32::from(*v),
            Some(Tag::Long(v)) => *v as i32,
            _ => 0,
        }
    }

    /// Like Minecraft's getString: empty when absent.
    pub fn string(&self, key: &str) -> String {
        match self.get(key) {
            Some(Tag::String(s)) => s.clone(),
            _ => String::new(),
        }
    }

    pub fn compound_keys(&self) -> Vec<&String> {
        match self {
            Tag::Compound(m) => m.keys().collect(),
            _ => vec![],
        }
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        if self.at + n > self.b.len() {
            return Err("the NBT data ends early".to_string());
        }
        let s = &self.b[self.at..self.at + n];
        self.at += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn i16(&mut self) -> Result<i16, String> {
        Ok(i16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn len(&mut self) -> Result<usize, String> {
        let n = self.i32()?;
        if n < 0 {
            return Err("a negative NBT length".to_string());
        }
        Ok(n as usize)
    }
    fn string(&mut self) -> Result<String, String> {
        let n = self.i16()? as u16 as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    fn payload(&mut self, id: u8, depth: usize) -> Result<Tag, String> {
        if depth > 512 {
            return Err("the NBT data nests too deep".to_string());
        }
        Ok(match id {
            1 => Tag::Byte(self.u8()? as i8),
            2 => Tag::Short(self.i16()?),
            3 => Tag::Int(self.i32()?),
            4 => Tag::Long(self.i64()?),
            5 => Tag::Float(f32::from_bits(self.i32()? as u32)),
            6 => Tag::Double(f64::from_bits(self.i64()? as u64)),
            7 => {
                let n = self.len()?;
                Tag::ByteArray(self.take(n)?.to_vec())
            }
            8 => Tag::String(self.string()?),
            9 => {
                let item = self.u8()?;
                let n = self.len()?;
                // every element takes at least a byte (a list of ends takes none, and is empty in practice): a longer list than the bytes left is a lie
                // that would make a few bytes cost a large allocation
                if n > self.b.len().saturating_sub(self.at) {
                    return Err("an NBT list is longer than the data".to_string());
                }
                let mut v = Vec::new();
                for _ in 0..n {
                    v.push(self.payload(item, depth + 1)?);
                }
                Tag::List(v)
            }
            10 => {
                let mut m = BTreeMap::new();
                loop {
                    let t = self.u8()?;
                    if t == 0 {
                        break;
                    }
                    let name = self.string()?;
                    m.insert(name, self.payload(t, depth + 1)?);
                }
                Tag::Compound(m)
            }
            11 => {
                let n = self.len()?;
                let mut v = Vec::new();
                for _ in 0..n {
                    v.push(self.i32()?);
                }
                Tag::IntArray(v)
            }
            12 => {
                let n = self.len()?;
                let mut v = Vec::new();
                for _ in 0..n {
                    v.push(self.i64()?);
                }
                Tag::LongArray(v)
            }
            other => return Err(format!("unknown NBT tag {other}")),
        })
    }
}

/// `NbtIo.read` of an uncompressed stream: the root compound (its name is dropped).
pub fn read_root(bytes: &[u8]) -> Result<Tag, String> {
    let mut r = Reader { b: bytes, at: 0 };
    let id = r.u8()?;
    if id != 10 {
        return Err("the root of the NBT data is not a compound".to_string());
    }
    r.string()?;
    r.payload(10, 0)
}
