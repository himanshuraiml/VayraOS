//! The kernel file: an ELF program that runs at any address once a list of places in it has
//! been corrected. Anything wrong with the file yields `None`, never a panic.

/// Of the address where it begins.
pub const ALIGN: usize = 2 << 20;
const MAX_SIZE: usize = 512 << 20;

pub struct Kernel<'a> {
    file: &'a [u8],
    /// In memory.
    pub size: usize,
    entry: usize,
}

#[derive(Clone, Copy)]
struct Part {
    kind: u32,
    from: usize,
    to: usize,
    file_size: usize,
    size: usize,
}

const LOAD: u32 = 1;
const DYNAMIC: u32 = 2;

fn number(data: &[u8], at: usize, len: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(len)?)?;
    usize::try_from(bytes.iter().rev().fold(0u64, |n, b| n << 8 | *b as u64)).ok()
}

impl<'a> Kernel<'a> {
    pub fn parse(file: &'a [u8]) -> Option<Self> {
        // 64 bits, any address, for this kind of processor.
        let fits = file.get(..7)? == b"\x7fELF\x02\x01\x01" && number(file, 16, 4)? == 0x3E_0003;
        let mut kernel = Self { file, size: 0, entry: number(file, 24, 8)? };
        if !fits || number(file, 54, 2)? != 56 {
            return None;
        }
        for i in 0..number(file, 56, 2)? {
            let p = kernel.part(i)?;
            if p.kind == LOAD {
                file.get(p.from..p.from.checked_add(p.file_size)?)?;
                let end = p.to.checked_add(p.size)?;
                if p.file_size > p.size || end > MAX_SIZE {
                    return None;
                }
                kernel.size = kernel.size.max(end);
            }
        }
        (kernel.entry < kernel.size).then_some(kernel)
    }

    fn part(&self, i: usize) -> Option<Part> {
        let at = number(self.file, 32, 8)?.checked_add(i * 56)?;
        let n = |offset, len| number(self.file, at.checked_add(offset)?, len);
        Some(Part { kind: n(0, 4)? as u32, from: n(8, 8)?, to: n(16, 8)?, file_size: n(32, 8)?, size: n(40, 8)? })
    }

    /// Copies it to `memory`, which is zeroed, as long as it is and at the address `base`.
    /// Returns the address of its first instruction.
    pub fn place(&self, memory: &mut [u8], base: u64) -> Option<u64> {
        let parts = (0..number(self.file, 56, 2)?).filter_map(|i| self.part(i));
        let mut list = None;
        for p in parts {
            match p.kind {
                LOAD => memory.get_mut(p.to..p.to + p.file_size)?.copy_from_slice(&self.file[p.from..p.from + p.file_size]),
                DYNAMIC => list = Some((p.to, p.size)),
                _ => {}
            }
        }
        // The list of places that hold an address.
        const TABLE: usize = 7;
        const TABLE_SIZE: usize = 8;
        const ADD_BASE: usize = 8;
        let (at, len) = list?;
        let find = |tag| (0..len / 16).find(|i| number(memory, at + i * 16, 8) == Some(tag)).and_then(|i| number(memory, at + i * 16 + 8, 8));
        let (first, size) = (find(TABLE).unwrap_or(0), find(TABLE_SIZE).unwrap_or(0));
        for i in 0..size / 24 {
            let entry = first.checked_add(i * 24)?;
            let (place, kind) = (number(memory, entry, 8)?, number(memory, entry + 8, 8)?);
            let value = base.wrapping_add(number(memory, entry + 16, 8)? as u64);
            if kind != ADD_BASE {
                return None;
            }
            memory.get_mut(place..place.checked_add(8)?)?.copy_from_slice(&value.to_le_bytes());
        }
        Some(base + self.entry as u64)
    }
}
