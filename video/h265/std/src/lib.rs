//! What `rust_h265` needs of the standard library, for programs with one thread. "Threads" run at
//! once and to their end, so waiting for another one can never succeed: it panics. The decoder
//! only does that if it is told to use several threads, which it isn't.
#![no_std]

extern crate alloc;

pub use alloc::{borrow, boxed, fmt, slice, string, vec};
pub use core::{any, array, cmp, error, hint, iter, marker, mem, num, ops, ptr};

pub mod prelude {
    pub mod v1 {
        pub use alloc::borrow::ToOwned;
        pub use alloc::boxed::Box;
        pub use alloc::string::{String, ToString};
        pub use alloc::vec::Vec;
        pub use alloc::{format, vec};
    }
}

pub mod collections {
    pub use alloc::collections::{BTreeMap, VecDeque};
}

pub mod sync {
    pub use alloc::sync::Arc;
    use core::cell::UnsafeCell;
    use core::convert::Infallible;
    use core::ops::{Deref, DerefMut};
    pub use core::sync::atomic;
    use core::sync::atomic::{AtomicBool, Ordering};

    pub struct Mutex<T> {
        is_locked: AtomicBool,
        value: UnsafeCell<T>,
    }

    // Only one guard exists at a time.
    unsafe impl<T: Send> Send for Mutex<T> {}
    unsafe impl<T: Send> Sync for Mutex<T> {}

    impl<T> core::fmt::Debug for Mutex<T> {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.write_str("Mutex")
        }
    }

    pub struct MutexGuard<'a, T>(&'a Mutex<T>);

    impl<T> Mutex<T> {
        pub const fn new(value: T) -> Self {
            Self { is_locked: AtomicBool::new(false), value: UnsafeCell::new(value) }
        }

        pub fn lock(&self) -> Result<MutexGuard<'_, T>, Infallible> {
            assert!(!self.is_locked.swap(true, Ordering::Acquire), "locked twice");
            Ok(MutexGuard(self))
        }
    }

    impl<T> Deref for MutexGuard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T {
            unsafe { &*self.0.value.get() }
        }
    }

    impl<T> DerefMut for MutexGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            unsafe { &mut *self.0.value.get() }
        }
    }

    impl<T> Drop for MutexGuard<'_, T> {
        fn drop(&mut self) {
            self.0.is_locked.store(false, Ordering::Release);
        }
    }

    #[derive(Debug)]
    pub struct Condvar;

    impl Condvar {
        #[allow(clippy::new_without_default)]
        pub const fn new() -> Self {
            Self
        }

        pub fn wait<'a, T>(&self, _: MutexGuard<'a, T>) -> Result<MutexGuard<'a, T>, Infallible> {
            panic!("nobody else can wake this")
        }

        pub fn notify_all(&self) {}
        pub fn notify_one(&self) {}
    }

    pub struct OnceLock<T>(UnsafeCell<Option<T>>, AtomicBool);

    // The value is written once, by whoever takes `1`, and read after it is there.
    unsafe impl<T: Send> Send for OnceLock<T> {}
    unsafe impl<T: Send + Sync> Sync for OnceLock<T> {}

    impl<T> OnceLock<T> {
        #[allow(clippy::new_without_default)]
        pub const fn new() -> Self {
            Self(UnsafeCell::new(None), AtomicBool::new(false))
        }

        /// Only for one thread, like everything here.
        pub fn set(&self, value: T) -> Result<(), T> {
            if self.1.swap(true, Ordering::AcqRel) {
                return Err(value);
            }
            unsafe { *self.0.get() = Some(value) };
            Ok(())
        }

        pub fn get(&self) -> Option<&T> {
            if !self.1.load(Ordering::Acquire) {
                return None;
            }
            unsafe { (*self.0.get()).as_ref() }
        }
    }

    impl<T> core::fmt::Debug for OnceLock<T> {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.write_str("OnceLock")
        }
    }

    pub mod mpsc {
        use super::{Arc, Mutex};
        use alloc::collections::VecDeque;

        pub struct Sender<T>(Arc<Mutex<VecDeque<T>>>);
        pub struct Receiver<T>(Arc<Mutex<VecDeque<T>>>);
        #[derive(Debug)]
        pub struct Nothing;

        pub fn channel<T>() -> (Sender<T>, Receiver<T>) {
            let queue = Arc::new(Mutex::new(VecDeque::new()));
            (Sender(queue.clone()), Receiver(queue))
        }

        impl<T> Sender<T> {
            pub fn send(&self, value: T) -> Result<(), Nothing> {
                match self.0.lock() {
                    Ok(mut queue) => queue.push_back(value),
                }
                Ok(())
            }
        }

        impl<T> Receiver<T> {
            pub fn recv(&self) -> Result<T, Nothing> {
                match self.0.lock() {
                    Ok(mut queue) => queue.pop_front().ok_or(Nothing),
                }
            }

            pub fn try_recv(&self) -> Result<T, Nothing> {
                self.recv()
            }
        }

        impl<T> Iterator for Receiver<T> {
            type Item = T;
            fn next(&mut self) -> Option<T> {
                self.recv().ok()
            }
        }
    }
}

pub mod panic {
    use super::thread::Result;
    use alloc::boxed::Box;
    use core::any::Any;
    pub use core::panic::AssertUnwindSafe;

    pub fn catch_unwind<T>(f: AssertUnwindSafe<impl FnOnce() -> T>) -> Result<T> {
        Ok((f.0)())
    }

    pub fn resume_unwind(_: Box<dyn Any + Send>) -> ! {
        panic!("a thread failed")
    }
}

pub mod thread {
    use alloc::boxed::Box;
    use alloc::string::String;
    use core::any::Any;
    use core::marker::PhantomData;

    pub type Result<T> = core::result::Result<T, Box<dyn Any + Send>>;

    pub fn panicking() -> bool {
        false
    }

    pub struct JoinHandle<T>(T);

    impl<T> JoinHandle<T> {
        pub fn join(self) -> Result<T> {
            Ok(self.0)
        }
    }

    pub struct Builder;

    impl Builder {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            Self
        }

        pub fn name(self, _: String) -> Self {
            self
        }

        pub fn spawn<T>(self, _: impl FnOnce() -> T) -> core::result::Result<JoinHandle<T>, &'static str> {
            Err("there is only one thread")
        }
    }

    pub struct Scope<'a>(PhantomData<&'a ()>);

    impl Scope<'_> {
        pub fn spawn<T>(&self, f: impl FnOnce() -> T) -> JoinHandle<T> {
            JoinHandle(f())
        }
    }

    pub fn scope<'a, T>(f: impl FnOnce(&Scope<'a>) -> T) -> T {
        f(&Scope(PhantomData))
    }
}
