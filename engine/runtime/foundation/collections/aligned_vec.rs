//! Provides [`AlignedVec`] based on [rkyv::util::AlignedVec](https://github.com/rkyv/rkyv/blob/main/rkyv/src/util/alloc/aligned_vec.rs)'s implementation but the alignment can be set at runtime.
//!
//! The original source code, adapted here, is copyright 2021 David Koloski, used here under the MIT License.
#![expect(unsafe_code, reason = "This struct needs to interact with raw memory")]

use alloc::alloc::{alloc, dealloc, handle_alloc_error, realloc};
use core::{
    alloc::Layout,
    borrow::{Borrow, BorrowMut},
    fmt,
    mem::ManuallyDrop,
    ops::{Deref, DerefMut, Index, IndexMut},
    ptr::NonNull,
    slice,
};

/// A byte buffer with a caller-specified power-of-two alignment.
pub struct AlignedVec {
    ptr: NonNull<u8>,
    align: usize,
    cap: usize,
    len: usize,
}

impl Drop for AlignedVec {
    fn drop(&mut self) {
        if self.cap != 0 {
            // SAFETY: both `ptr` and `layout` are valid
            unsafe {
                dealloc(self.ptr.as_ptr(), self.layout());
            }
        }
    }
}

impl AlignedVec {
    #[inline]
    pub fn alignment(&self) -> usize {
        self.align
    }

    fn max_capacity(&self) -> usize {
        isize::MAX as usize + 1 - self.align
    }

    #[inline]
    pub fn new(align: usize) -> Self {
        Self::with_capacity(align, 0)
    }

    #[inline]
    pub fn with_capacity(align: usize, capacity: usize) -> Self {
        assert!(align < isize::MAX as usize, "alignment too large");
        let layout = Layout::from_size_align(capacity, align).expect("invalid AlignedVec layout");
        let ptr = if capacity == 0 {
            layout.dangling_ptr()
        } else {
            // SAFETY: layout has nonzero size.
            NonNull::new(unsafe { alloc(layout) }).unwrap_or_else(|| handle_alloc_error(layout))
        };
        Self {
            ptr,
            align,
            cap: capacity,
            len: 0,
        }
    }

    #[inline]
    fn layout(&self) -> Layout {
        // SAFETY: `cap` and `align` are valid for layout
        unsafe { Layout::from_size_align_unchecked(self.cap, self.alignment()) }
    }

    #[inline]
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// # Safety
    ///
    /// - `new_cap` when rounded up to the nearest multiple of align must not overflow `isize`
    /// - `new_cap` must be greater than or equal to [`len()`](AlignedVec::len)
    pub unsafe fn change_capacity(&mut self, new_cap: usize) {
        debug_assert!(new_cap <= self.max_capacity());
        debug_assert!(new_cap >= self.len);

        if self.cap == 0 || new_cap == 0 {
            // In either case len is zero. Drop frees any previous allocation.
            *self = Self::with_capacity(self.align, new_cap);
            return;
        }
        // SAFETY: both sizes are nonzero, the old layout matches, and new_cap fits.
        let ptr = unsafe { realloc(self.ptr.as_ptr(), self.layout(), new_cap) };
        self.ptr = NonNull::new(ptr).unwrap_or_else(|| {
            handle_alloc_error(Layout::from_size_align(new_cap, self.align).unwrap())
        });
        self.cap = new_cap;
    }

    #[inline]
    pub fn shrink_to_fit(&mut self) {
        if self.cap != self.len {
            // SAFETY: New capacity is equal to length, and cannot exceed max as it's shrinking
            unsafe { self.change_capacity(self.len) };
        }
    }

    #[inline]
    pub fn as_mut_ptr(&mut self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `ptr` and `len` are valid to construct slice
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }

    #[inline]
    pub fn as_ptr(&self) -> *const u8 {
        self.ptr.as_ptr()
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `ptr` and `len` are valid to construct slice
        unsafe { slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.cap
    }

    pub fn reserve(&mut self, additional: usize) {
        // Cannot wrap because capacity always exceeds len,
        // but avoids having to handle potential overflow here
        let remaining = self.cap.wrapping_sub(self.len);
        if additional > remaining {
            self.do_reserve(additional);
        }
    }

    #[cold]
    fn do_reserve(&mut self, additional: usize) {
        let new_cap = self
            .len
            .checked_add(additional)
            .expect("cannot reserve a larger AlignedVec");
        // SAFETY: `do_reserve` is only called when capacity grows
        unsafe { self.grow_capacity_to(new_cap) };
    }

    /// # Safety
    ///
    /// - `new_cap` must be greater than current
    ///   [`capacity()`](AlignedVec::capacity)
    pub unsafe fn grow_capacity_to(&mut self, new_cap: usize) {
        debug_assert!(new_cap > self.cap);

        let max = self.max_capacity();
        assert!(new_cap <= max, "cannot reserve a larger AlignedVec");
        let capacity = new_cap.next_power_of_two().clamp(8, max);
        // SAFETY: new_cap exceeds the previous capacity and the result fits the layout.
        unsafe { self.change_capacity(capacity) };
    }

    pub fn resize(&mut self, new_len: usize, value: u8) {
        if new_len > self.len {
            let additional = new_len - self.len;
            self.reserve(additional);
            // SAFETY: ptr is valid to write after `reserve`
            unsafe {
                core::ptr::write_bytes(self.ptr.as_ptr().add(self.len), value, additional);
            }
        }
        // SAFETY: required elements are initialized for `new_len`
        unsafe {
            self.set_len(new_len);
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn leak(self) -> &'static mut [u8] {
        let mut me = ManuallyDrop::new(self);
        // SAFETY: `ptr` and `len` are valid to construct slice
        unsafe { slice::from_raw_parts_mut(me.as_mut_ptr(), me.len) }
    }

    pub fn extend_from_slice(&mut self, other: &[u8]) {
        self.reserve(other.len());
        // SAFETY: memory is reserved for copy
        unsafe {
            core::ptr::copy_nonoverlapping(
                other.as_ptr(),
                self.as_mut_ptr().add(self.len()),
                other.len(),
            );
        }
        self.len += other.len();
    }

    #[inline]
    pub fn pop(&mut self) -> Option<u8> {
        if self.len == 0 {
            None
        } else {
            let result = self[self.len - 1];
            self.len -= 1;
            Some(result)
        }
    }

    #[inline]
    pub fn push(&mut self, value: u8) {
        self.reserve(1);
        // SAFETY: memory is reserved for writing.
        unsafe {
            self.as_mut_ptr().add(self.len).write(value);
            self.len += 1;
        }
    }

    pub fn reserve_exact(&mut self, additional: usize) {
        let new_cap = self
            .len
            .checked_add(additional)
            .expect("cannot reserve a larger AlignedVec");
        if new_cap > self.cap {
            assert!(
                new_cap <= self.max_capacity(),
                "cannot reserve a larger AlignedVec"
            );
            // SAFETY: `new_cap` is `self.len + additional` thus it is >= `self.len`
            unsafe { self.change_capacity(new_cap) };
        }
    }

    /// # Safety
    ///
    /// - `new_len` must be less than or equal to
    ///   [`capacity()`](AlignedVec::capacity)
    /// - The elements at `old_len..new_len` must be initialized
    pub unsafe fn set_len(&mut self, new_len: usize) {
        debug_assert!(new_len <= self.capacity());

        self.len = new_len;
    }

    #[must_use = "losing the pointer will leak memory"]
    /// Transfers ownership as (pointer, alignment, length, capacity).
    pub fn into_raw_parts(self) -> (NonNull<u8>, usize, usize, usize) {
        let this = ManuallyDrop::new(self);
        (this.ptr, this.align, this.len, this.cap)
    }

    /// # Safety
    ///
    /// Transfer exclusive ownership of a pointer aligned to `align`, with
    /// `len <= cap` and the first `len` bytes initialized. The layout must
    /// be valid and `align < isize::MAX`. For nonzero capacity the global
    /// allocator must have allocated exactly `cap` bytes at this alignment.
    pub unsafe fn from_raw_parts(ptr: NonNull<u8>, align: usize, len: usize, cap: usize) -> Self {
        Self {
            ptr,
            align,
            len,
            cap,
        }
    }
}

impl AsMut<[u8]> for AlignedVec {
    fn as_mut(&mut self) -> &mut [u8] {
        self.as_mut_slice()
    }
}

impl AsRef<[u8]> for AlignedVec {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl Borrow<[u8]> for AlignedVec {
    fn borrow(&self) -> &[u8] {
        self.as_slice()
    }
}

impl BorrowMut<[u8]> for AlignedVec {
    fn borrow_mut(&mut self) -> &mut [u8] {
        self.as_mut_slice()
    }
}

impl Clone for AlignedVec {
    fn clone(&self) -> Self {
        let mut result = Self::with_capacity(self.align, self.len);
        result.extend_from_slice(self);
        result
    }
}

impl fmt::Debug for AlignedVec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(f)
    }
}

impl Deref for AlignedVec {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl DerefMut for AlignedVec {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.as_mut_slice()
    }
}

impl<I: slice::SliceIndex<[u8]>> Index<I> for AlignedVec {
    type Output = <I as slice::SliceIndex<[u8]>>::Output;

    fn index(&self, index: I) -> &Self::Output {
        &self.as_slice()[index]
    }
}

impl<I: slice::SliceIndex<[u8]>> IndexMut<I> for AlignedVec {
    fn index_mut(&mut self, index: I) -> &mut Self::Output {
        &mut self.as_mut_slice()[index]
    }
}

// SAFETY: `AlignedVec`, like `Vec<u8>`, is safe to send to another thread
unsafe impl Send for AlignedVec {}

// SAFETY: `AlignedVec`, like `Vec<u8>`, is safe to share between threads
unsafe impl Sync for AlignedVec {}

impl Unpin for AlignedVec {}
