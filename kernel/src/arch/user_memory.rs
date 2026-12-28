//! Copies between the kernel and the memory of programs, page by page.

use new_os_hal::frames::PAGE_SIZE;

use super::mmu::AddressSpace;

impl AddressSpace {
    /// Copies from user memory, checking every page. Never faults the kernel.
    pub fn copy_in(&self, va: u64, out: &mut [u8]) -> bool {
        self.for_each_piece(va, out.len(), false, |phys, done, n| unsafe {
            core::ptr::copy_nonoverlapping(phys as *const u8, out[done..].as_mut_ptr(), n)
        })
    }

    /// Copies to user memory. Check with [`Self::is_writable`] first: on failure
    /// some bytes may already have been written.
    pub fn copy_out(&self, va: u64, data: &[u8]) -> bool {
        self.for_each_piece(va, data.len(), true, |phys, done, n| unsafe {
            core::ptr::copy_nonoverlapping(data[done..].as_ptr(), phys as *mut u8, n)
        })
    }

    pub fn is_writable(&self, va: u64, len: usize) -> bool {
        self.for_each_piece(va, len, true, |_, _, _| ())
    }

    /// Calls `f(physical, offset, length)` per page piece; `false` if any is not allowed.
    fn for_each_piece(
        &self,
        va: u64,
        len: usize,
        write: bool,
        mut f: impl FnMut(usize, usize, usize),
    ) -> bool {
        if va.checked_add(len as u64).is_none() {
            return false;
        }
        let mut done = 0;
        while done < len {
            let at = va + done as u64;
            let n = (PAGE_SIZE - at as usize % PAGE_SIZE).min(len - done);
            let Some(phys) = self.translate(at, write) else {
                return false;
            };
            f(phys, done, n);
            done += n;
        }
        true
    }
}
