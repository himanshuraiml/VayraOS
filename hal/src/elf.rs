//! Validating ELF64 (static executable for this processor) parser (`no_std`).
//!
//! Every field is treated as untrusted: a malformed file yields `Err`, never a panic.

const PT_LOAD: u32 = 1;
/// Its size says how much stack the program wants.
const PT_GNU_STACK: u32 = 0x6474_E551;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const EHDR_LEN: usize = 64;
const PHDR_LEN: usize = 56;
const PAGE: u64 = 4096;
/// The kind of processor, and what every instruction's address can be divided by.
const MACHINE: u16 = if cfg!(target_arch = "x86_64") { 0x3E } else { 0xB7 };
const INSTRUCTION: u64 = if cfg!(target_arch = "x86_64") { 1 } else { 4 };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfError {
    BadHeader,
    Truncated,
    BadSegment,
    /// A segment asked to be both writable and executable.
    WritableCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment<'a> {
    /// Page-aligned start address.
    pub vaddr: u64,
    pub mem_size: u64,
    pub data: &'a [u8],
    pub write: bool,
    pub exec: bool,
}

#[derive(Debug)]
pub struct Elf<'a> {
    bytes: &'a [u8],
    pub entry: u64,
    phoff: usize,
    phnum: usize,
    lo: u64,
    hi: u64,
}

fn field<const N: usize>(b: &[u8], off: usize) -> Result<[u8; N], ElfError> {
    let end = off.checked_add(N).ok_or(ElfError::Truncated)?;
    let s = b.get(off..end).ok_or(ElfError::Truncated)?;
    s.try_into().map_err(|_| ElfError::Truncated)
}

fn u16_at(b: &[u8], off: usize) -> Result<u16, ElfError> {
    field(b, off).map(u16::from_le_bytes)
}

fn u32_at(b: &[u8], off: usize) -> Result<u32, ElfError> {
    field(b, off).map(u32::from_le_bytes)
}

fn u64_at(b: &[u8], off: usize) -> Result<u64, ElfError> {
    field(b, off).map(u64::from_le_bytes)
}

impl<'a> Elf<'a> {
    /// Parses `bytes`; every segment must lie inside `[lo, hi)`.
    pub fn parse(bytes: &'a [u8], lo: u64, hi: u64) -> Result<Self, ElfError> {
        let ident: [u8; 7] = field(bytes, 0)?;
        // Magic, 64-bit, little-endian, version 1.
        if ident != *b"\x7fELF\x02\x01\x01"
            || u16_at(bytes, 16)? != 2 // ET_EXEC
            || u16_at(bytes, 18)? != MACHINE
            || u16_at(bytes, 54)? as usize != PHDR_LEN
        {
            return Err(ElfError::BadHeader);
        }
        let phoff = usize::try_from(u64_at(bytes, 32)?).map_err(|_| ElfError::Truncated)?;
        let elf = Self {
            bytes,
            entry: u64_at(bytes, 24)?,
            phoff,
            phnum: u16_at(bytes, 56)? as usize,
            lo,
            hi,
        };
        if phoff < EHDR_LEN {
            return Err(ElfError::BadHeader);
        }
        let mut entry_ok = false;
        for seg in elf.segments() {
            let seg = seg?;
            entry_ok |= seg.exec && (seg.vaddr..seg.vaddr + seg.mem_size).contains(&elf.entry);
        }
        if entry_ok && elf.entry % INSTRUCTION == 0 {
            Ok(elf)
        } else {
            Err(ElfError::BadHeader)
        }
    }

    pub fn segments(&self) -> impl Iterator<Item = Result<Segment<'a>, ElfError>> + '_ {
        (0..self.phnum).filter_map(|i| self.segment(i).transpose())
    }

    /// How much stack the program asks for, if it does.
    pub fn stack_size(&self) -> Option<u64> {
        (0..self.phnum).find_map(|i| {
            let tail = self.bytes.get(self.phoff.checked_add(i * PHDR_LEN)?..)?;
            let is_stack = u32_at(tail, 0).ok()? == PT_GNU_STACK;
            is_stack.then(|| u64_at(tail, 40).ok())?.filter(|size| *size != 0)
        })
    }

    fn segment(&self, i: usize) -> Result<Option<Segment<'a>>, ElfError> {
        let b = self.bytes;
        let ph = self
            .phoff
            .checked_add(i * PHDR_LEN)
            .ok_or(ElfError::Truncated)?;
        let tail = b.get(ph..).ok_or(ElfError::Truncated)?;
        if u32_at(tail, 0)? != PT_LOAD {
            return Ok(None);
        }
        let flags = u32_at(tail, 4)?;
        let offset = u64_at(tail, 8)?;
        let vaddr = u64_at(tail, 16)?;
        let file_size = u64_at(tail, 32)?;
        let mem_size = u64_at(tail, 40)?;
        if mem_size == 0 {
            return Ok(None);
        }
        let end = vaddr.checked_add(mem_size).ok_or(ElfError::BadSegment)?;
        if vaddr % PAGE != 0 || file_size > mem_size || vaddr < self.lo || end > self.hi {
            return Err(ElfError::BadSegment);
        }
        if flags & (PF_X | PF_W) == PF_X | PF_W {
            return Err(ElfError::WritableCode);
        }
        let file_end = offset.checked_add(file_size).ok_or(ElfError::Truncated)?;
        let data = b
            .get(offset as usize..file_end as usize)
            .ok_or(ElfError::Truncated)?;
        Ok(Some(Segment {
            vaddr,
            mem_size,
            data,
            write: flags & PF_W != 0,
            exec: flags & PF_X != 0,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LO: u64 = 0x10000;
    const HI: u64 = 0x100000;

    fn image(flags: u32, vaddr: u64, file_size: u64, mem_size: u64) -> Vec<u8> {
        let mut v = vec![0u8; 256];
        v[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        v[16..18].copy_from_slice(&2u16.to_le_bytes());
        v[18..20].copy_from_slice(&MACHINE.to_le_bytes());
        v[24..32].copy_from_slice(&LO.to_le_bytes());
        v[32..40].copy_from_slice(&64u64.to_le_bytes());
        v[54..56].copy_from_slice(&56u16.to_le_bytes());
        v[56..58].copy_from_slice(&1u16.to_le_bytes());
        v[64..68].copy_from_slice(&1u32.to_le_bytes());
        v[68..72].copy_from_slice(&flags.to_le_bytes());
        v[72..80].copy_from_slice(&128u64.to_le_bytes());
        v[80..88].copy_from_slice(&vaddr.to_le_bytes());
        v[96..104].copy_from_slice(&file_size.to_le_bytes());
        v[104..112].copy_from_slice(&mem_size.to_le_bytes());
        v
    }

    #[test]
    fn loads_valid_segment() {
        let img = image(5, LO, 16, 5000);
        let elf = Elf::parse(&img, LO, HI).unwrap();
        let seg = elf.segments().next().unwrap().unwrap();
        assert_eq!((seg.data.len(), seg.mem_size), (16, 5000));
        assert!(seg.exec && !seg.write);
    }

    #[test]
    fn stack_size() {
        let mut img = image(5, LO, 16, 16);
        assert_eq!(Elf::parse(&img, LO, HI).unwrap().stack_size(), None);
        img.resize(400, 0);
        img[56] = 2;
        img[120..124].copy_from_slice(&PT_GNU_STACK.to_le_bytes());
        assert_eq!(Elf::parse(&img, LO, HI).unwrap().stack_size(), None);
        img[160..168].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(Elf::parse(&img, LO, HI).unwrap().stack_size(), Some(u64::MAX));
    }

    #[test]
    fn rejects_hostile_segments() {
        let err = |img: Vec<u8>| Elf::parse(&img, LO, HI).unwrap_err();
        assert_eq!(err(image(7, LO, 16, 16)), ElfError::WritableCode);
        assert_eq!(err(image(5, 0, 16, 16)), ElfError::BadSegment);
        assert_eq!(err(image(5, LO, 16, HI)), ElfError::BadSegment);
        assert_eq!(err(image(5, LO, 16, u64::MAX)), ElfError::BadSegment);
        assert_eq!(err(image(5, LO, 32, 16)), ElfError::BadSegment);
        assert_eq!(err(image(5, LO + 4, 16, 16)), ElfError::BadSegment);
        assert_eq!(err(image(5, LO, 4000, 4000)), ElfError::Truncated);
        assert_eq!(err(image(4, LO, 16, 16)), ElfError::BadHeader); // entry not executable
    }

    #[test]
    fn never_panics_on_corrupted_bytes() {
        let good = image(5, LO, 16, 16);
        for len in 0..good.len() {
            let _ = Elf::parse(&good[..len], LO, HI);
        }
        for i in 0..good.len() {
            for v in [0x00, 0x01, 0x7F, 0x80, 0xFF] {
                let mut bad = good.clone();
                bad[i] = v;
                let _ = Elf::parse(&bad, LO, HI);
            }
        }
    }
}
