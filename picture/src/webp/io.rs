//! Reading from bytes in memory, in place of `std::io`.

use super::DecodingError;
use alloc::vec::Vec;

pub trait Read {
    fn read_exact(&mut self, out: &mut [u8]) -> Result<(), DecodingError>;
    fn read_to_end(&mut self, out: &mut Vec<u8>) -> Result<(), DecodingError>;

    fn read_u16(&mut self) -> Result<u16, DecodingError> {
        let mut b = [0; 2];
        self.read_exact(&mut b).map(|()| u16::from_le_bytes(b))
    }

    fn read_u24(&mut self) -> Result<u32, DecodingError> {
        let mut b = [0; 4];
        self.read_exact(&mut b[..3]).map(|()| u32::from_le_bytes(b))
    }
}

pub trait BufRead: Read {
    fn fill_buf(&mut self) -> Result<&[u8], DecodingError>;
    fn consume(&mut self, count: usize);
}

impl Read for &[u8] {
    fn read_exact(&mut self, out: &mut [u8]) -> Result<(), DecodingError> {
        let (now, rest) = self.split_at_checked(out.len()).ok_or(DecodingError::BitStreamError)?;
        out.copy_from_slice(now);
        *self = rest;
        Ok(())
    }

    fn read_to_end(&mut self, out: &mut Vec<u8>) -> Result<(), DecodingError> {
        out.extend_from_slice(self);
        *self = &[];
        Ok(())
    }
}

impl BufRead for &[u8] {
    fn fill_buf(&mut self) -> Result<&[u8], DecodingError> {
        Ok(self)
    }

    fn consume(&mut self, count: usize) {
        *self = &self[count..];
    }
}
