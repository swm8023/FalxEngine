//! Type-erased shared, mutable and owning pointers.
//!
//! Before converting to a reference, ensure the address is non-null, aligned,
//! and in bounds for a live, initialized value of the correct type. Uphold
//! the borrow lifetime and Rust's aliasing rules, including for zero-sized types.
#![expect(unsafe_code, reason = "Raw pointers are inherently unsafe.")]

pub use crate::{deconstruct_moving_ptr, get_pattern, move_as_ptr};
use core::{
    cell::UnsafeCell,
    fmt::{self, Debug, Formatter, Pointer},
    marker::PhantomData,
    mem::{self, ManuallyDrop, MaybeUninit},
    ops::{Deref, DerefMut, Range},
    ptr::{self, NonNull},
};

/// The pointer is aligned for its pointee type.
#[derive(Debug, Copy, Clone)]
pub struct Aligned;

/// The pointer may be unaligned. Forming a reference still requires alignment.
#[derive(Debug, Copy, Clone)]
pub struct Unaligned;

/// Selects the memory operations for [`Aligned`] and [`Unaligned`] pointers.
pub trait IsAligned: sealed::Sealed {
    /// Moves a `T` out of `ptr`.
    ///
    /// # Safety
    /// The pointer must be readable and point to an initialized `T`. [`Aligned`]
    /// requires alignment for `T`. Do not reuse a moved non-`Copy` value.
    #[doc(hidden)]
    unsafe fn read_ptr<T>(ptr: *const T) -> T;

    /// Copies `count` elements from `src` to `dst`.
    ///
    /// # Safety
    /// The regions must be disjoint and valid for reading and writing respectively
    /// for `count * size_of::<T>()` bytes. [`Aligned`] requires both to be aligned for `T`.
    #[doc(hidden)]
    unsafe fn copy_nonoverlapping<T>(src: *const T, dst: *mut T, count: usize);

    /// Drops the value at `ptr`.
    ///
    /// # Safety
    /// The caller must own an initialized, readable and writable `T` at `ptr`.
    /// [`Aligned`] requires alignment for `T`. Only the destructor may access the value
    /// during the call. Treat the location as uninitialized afterwards.
    #[doc(hidden)]
    unsafe fn drop_in_place<T>(ptr: *mut T);
}

impl IsAligned for Aligned {
    #[inline]
    unsafe fn read_ptr<T>(ptr: *const T) -> T {
        // SAFETY: The caller supplies a readable, initialized and aligned `T`.
        unsafe { ptr.read() }
    }

    #[inline]
    unsafe fn copy_nonoverlapping<T>(src: *const T, dst: *mut T, count: usize) {
        // SAFETY: The caller provides valid, disjoint regions aligned for `T`.
        unsafe {
            ptr::copy_nonoverlapping(src, dst, count);
        }
    }

    #[inline]
    unsafe fn drop_in_place<T>(ptr: *mut T) {
        // SAFETY: The caller grants exclusive access to a valid, aligned `T` for drop.
        unsafe {
            ptr::drop_in_place(ptr);
        }
    }
}

impl IsAligned for Unaligned {
    #[inline]
    unsafe fn read_ptr<T>(ptr: *const T) -> T {
        // SAFETY: The caller supplies a readable, initialized `T`. Alignment is optional.
        unsafe { ptr.read_unaligned() }
    }

    #[inline]
    unsafe fn copy_nonoverlapping<T>(src: *const T, dst: *mut T, count: usize) {
        // SAFETY: The caller guarantees valid, disjoint regions. Byte copies need no alignment.
        unsafe {
            ptr::copy_nonoverlapping::<u8>(
                src.cast::<u8>(),
                dst.cast::<u8>(),
                count * size_of::<T>(),
            );
        }
    }

    #[inline]
    unsafe fn drop_in_place<T>(ptr: *mut T) {
        // SAFETY: The caller owns a valid `T`. Move it to aligned storage before dropping it.
        unsafe {
            drop(ptr.read_unaligned());
        }
    }
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::Aligned {}
    impl Sealed for super::Unaligned {}
}

/// A non-null pointer restricted to shared access. The caller tracks its lifetime.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct ConstNonNull<T: ?Sized>(NonNull<T>);

impl<T: ?Sized> ConstNonNull<T> {
    /// Returns `None` for a null pointer.
    pub fn new(ptr: *const T) -> Option<Self> {
        NonNull::new(ptr.cast_mut()).map(Self)
    }

    /// Constructs a read-only pointer.
    ///
    /// # Safety
    /// `ptr` must be non-null.
    pub const unsafe fn new_unchecked(ptr: *const T) -> Self {
        // SAFETY: The caller guarantees a non-null pointer.
        unsafe { Self(NonNull::new_unchecked(ptr.cast_mut())) }
    }

    /// Borrows the value for a caller-chosen lifetime.
    ///
    /// # Safety
    /// The pointer must be aligned and readable as an initialized `T` for all of `'a`.
    /// Prevent mutation for that lifetime except through [`UnsafeCell`].
    #[inline]
    pub unsafe fn as_ref<'a>(&self) -> &'a T {
        // SAFETY: The caller guarantees the requirements of `NonNull::as_ref`.
        unsafe { self.0.as_ref() }
    }
}

impl<T: ?Sized> From<NonNull<T>> for ConstNonNull<T> {
    fn from(value: NonNull<T>) -> ConstNonNull<T> {
        ConstNonNull(value)
    }
}

impl<'a, T: ?Sized> From<&'a T> for ConstNonNull<T> {
    fn from(value: &'a T) -> ConstNonNull<T> {
        ConstNonNull(NonNull::from(value))
    }
}

impl<'a, T: ?Sized> From<&'a mut T> for ConstNonNull<T> {
    fn from(value: &'a mut T) -> ConstNonNull<T> {
        ConstNonNull(NonNull::from(value))
    }
}

/// A shared borrow with the pointee type erased. The value must remain valid
/// for `'a` and may only be mutated through [`UnsafeCell`].
#[derive(Copy, Clone)]
#[repr(transparent)]
pub struct Ptr<'a, A: IsAligned = Aligned>(NonNull<u8>, PhantomData<(&'a u8, A)>);

/// An exclusive borrow with the pointee type erased. The value must remain
/// valid and exclusively accessible through this pointer for `'a`.
#[repr(transparent)]
pub struct PtrMut<'a, A: IsAligned = Aligned>(NonNull<u8>, PhantomData<(&'a mut u8, A)>);

/// Exclusive ownership of a type-erased value in borrowed storage.
/// Move it into storage, read it, or invoke its destructor explicitly.
/// Dropping the pointer alone leaves the value untouched. The allocation
/// belongs to the caller.
#[repr(transparent)]
pub struct OwningPtr<'a, A: IsAligned = Aligned>(NonNull<u8>, PhantomData<(&'a mut u8, A)>);

/// Owns a `T` in borrowed storage and drops it unless ownership is transferred.
/// [`deconstruct_moving_ptr!`] splits this ownership across the fields.
#[repr(transparent)]
pub struct MovingPtr<'a, T, A: IsAligned = Aligned>(NonNull<T>, PhantomData<(&'a mut T, A)>);

macro_rules! impl_ptr {
    ($ptr:ident) => {
        impl<'a> $ptr<'a, Aligned> {
            /// Discards the alignment guarantee.
            pub fn to_unaligned(self) -> $ptr<'a, Unaligned> {
                $ptr(self.0, PhantomData)
            }
        }

        impl<'a, A: IsAligned> From<$ptr<'a, A>> for NonNull<u8> {
            fn from(ptr: $ptr<'a, A>) -> Self {
                ptr.0
            }
        }

        impl<A: IsAligned> $ptr<'_, A> {
            /// Offsets the pointer by `count` bytes.
            ///
            /// # Safety
            /// The offset must stay in the allocation and preserve non-nullness,
            /// access rights, lifetime and any alignment required by `A`.
            #[inline]
            pub unsafe fn byte_offset(self, count: isize) -> Self {
                Self(
                    // SAFETY: The caller upholds safety for `offset` and ensures the result is not null.
                    unsafe { NonNull::new_unchecked(self.0.as_ptr().offset(count)) },
                    PhantomData,
                )
            }

            /// Advances the pointer by `count` bytes.
            ///
            /// # Safety
            /// The offset must stay in the allocation and preserve non-nullness,
            /// access rights, lifetime and any alignment required by `A`.
            #[inline]
            pub unsafe fn byte_add(self, count: usize) -> Self {
                Self(
                    // SAFETY: The caller upholds safety for `add` and ensures the result is not null.
                    unsafe { NonNull::new_unchecked(self.0.as_ptr().add(count)) },
                    PhantomData,
                )
            }
        }

        impl<A: IsAligned> Pointer for $ptr<'_, A> {
            #[inline]
            fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
                Pointer::fmt(&self.0, f)
            }
        }

        impl Debug for $ptr<'_, Aligned> {
            #[inline]
            fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
                write!(f, "{}<Aligned>({:?})", stringify!($ptr), self.0)
            }
        }

        impl Debug for $ptr<'_, Unaligned> {
            #[inline]
            fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
                write!(f, "{}<Unaligned>({:?})", stringify!($ptr), self.0)
            }
        }
    };
}

impl_ptr!(Ptr);
impl_ptr!(PtrMut);
impl_ptr!(OwningPtr);

impl<'a, T> MovingPtr<'a, T, Aligned> {
    /// Discards the alignment guarantee.
    #[inline]
    pub fn to_unaligned(self) -> MovingPtr<'a, T, Unaligned> {
        let value = MovingPtr(self.0, PhantomData);
        mem::forget(self);
        value
    }

    /// Takes ownership of the value in `value`. Prefer [`move_as_ptr!`].
    ///
    /// # Safety
    /// `value` must contain an initialized `T`. Treat its storage as uninitialized
    /// after the move unless the value was explicitly left in place.
    #[inline]
    pub unsafe fn from_value(value: &'a mut MaybeUninit<T>) -> Self {
        // SAFETY: `MaybeUninit<T>` has the layout of `T`, initialized by the caller.
        MovingPtr(NonNull::from(value).cast::<T>(), PhantomData)
    }
}

impl<'a, T, A: IsAligned> MovingPtr<'a, T, A> {
    /// Takes ownership of a `T` at a raw address. Prefer [`move_as_ptr!`].
    ///
    /// # Safety
    /// `inner` must point to an initialized `T` with exclusive read and write
    /// access for `'a`. Honor the alignment of `T` when `A` is [`Aligned`].
    #[inline]
    pub unsafe fn new(inner: NonNull<T>) -> Self {
        Self(inner, PhantomData)
    }

    /// Allows `f` to move fields out. Returns the remaining storage alongside its result.
    /// The storage may only be read as `T` again after every field is initialized.
    #[inline]
    pub fn partial_move<R>(
        self,
        f: impl FnOnce(MovingPtr<'_, T, A>) -> R,
    ) -> (MovingPtr<'a, MaybeUninit<T>, A>, R) {
        let partial_ptr = self.0;
        let ret = f(self);
        (
            MovingPtr(partial_ptr.cast::<MaybeUninit<T>>(), PhantomData),
            ret,
        )
    }

    /// Reads the value pointed to by this pointer.
    #[inline]
    pub fn read(self) -> T {
        // SAFETY: We own an initialized `T` and `A` selects the appropriate read.
        let value = unsafe { A::read_ptr(self.0.as_ptr()) };
        mem::forget(self);
        value
    }

    /// Moves this value to `dst` without dropping any prior contents.
    ///
    /// # Safety
    /// `dst` must be writable for one `T`, disjoint from the source and aligned
    /// for `T` when `A` is [`Aligned`]. The caller handles any previous value.
    #[inline]
    pub unsafe fn write_to(self, dst: *mut T) {
        let src = self.0.as_ptr();
        mem::forget(self);
        // SAFETY: The caller ensures a disjoint writable destination with matching
        // alignment. Forgetting `self` transfers ownership without dropping the source.
        unsafe { A::copy_nonoverlapping(src, dst, 1) };
    }

    /// Replaces `*dst`, dropping its previous value.
    #[inline]
    pub fn assign_to(self, dst: &mut T) {
        // Write directly to the destination even if the old value panics on drop.

        struct DropGuard<'a, 'b, T, A: IsAligned> {
            src: ManuallyDrop<MovingPtr<'a, T, A>>,
            dst: &'b mut T,
        }

        impl<'a, 'b, T, A: IsAligned> Drop for DropGuard<'a, 'b, T, A> {
            fn drop(&mut self) {
                // SAFETY: The guard owns `src` and takes it only once, here.
                let src = unsafe { ManuallyDrop::take(&mut self.src) };

                // SAFETY: `dst` is an exclusive, aligned destination disjoint from `src`.
                unsafe { src.write_to(self.dst) };
            }
        }

        let guard = DropGuard {
            src: ManuallyDrop::new(self),
            dst,
        };

        // SAFETY: The old value is exclusively borrowed and initialized.
        // The guard fills its slot before the borrow ends, including on unwind.
        unsafe {
            ptr::drop_in_place(guard.dst);
        }
    }

    /// Moves ownership of one field. Prefer [`deconstruct_moving_ptr!`].
    ///
    /// # Safety
    /// `f` must project to a non-null, initialized `U` field of this value.
    /// For [`Aligned`], `T` must not be packed. Project each field at most once
    /// and never alias it. After projection, prevent use or drop of the whole
    /// value, even on panic. Other fields can still be moved or dropped separately.
    #[inline(always)]
    pub unsafe fn move_field<U>(&self, f: impl Fn(*mut T) -> *mut U) -> MovingPtr<'a, U, A> {
        MovingPtr(
            // SAFETY: The caller projects to a valid, non-null field of type `U`.
            unsafe { NonNull::new_unchecked(f(self.0.as_ptr())) },
            PhantomData,
        )
    }
}

impl<'a, T, A: IsAligned> MovingPtr<'a, MaybeUninit<T>, A> {
    /// Projects a field without assuming that it has been initialized.
    ///
    /// # Safety
    /// `f` must project to a non-null `U` field without reading uninitialized data.
    /// For [`Aligned`], `T` must not be packed. As with [`Self::move_field`], keep
    /// fields disjoint and prevent use or drop of the whole value, even on panic.
    #[inline(always)]
    pub unsafe fn move_maybe_uninit_field<U>(
        &self,
        f: impl Fn(*mut T) -> *mut U,
    ) -> MovingPtr<'a, MaybeUninit<U>, A> {
        let self_ptr = self.0.as_ptr().cast::<T>();
        // SAFETY: The caller projects to a non-null field. `MaybeUninit` preserves its layout.
        let field_ptr = unsafe { NonNull::new_unchecked(f(self_ptr)) };
        MovingPtr(field_ptr.cast::<MaybeUninit<U>>(), PhantomData)
    }
}

impl<'a, T, A: IsAligned> MovingPtr<'a, MaybeUninit<T>, A> {
    /// Restores ownership of an initialized value.
    ///
    /// # Safety
    /// Every field must be initialized and the entire value valid as `T`.
    #[inline]
    pub unsafe fn assume_init(self) -> MovingPtr<'a, T, A> {
        let value = MovingPtr(self.0.cast::<T>(), PhantomData);
        mem::forget(self);
        value
    }
}

impl<T, A: IsAligned> Pointer for MovingPtr<'_, T, A> {
    #[inline]
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Pointer::fmt(&self.0, f)
    }
}

impl<T> Debug for MovingPtr<'_, T, Aligned> {
    #[inline]
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "MovingPtr<Aligned>({:?})", self.0)
    }
}

impl<T> Debug for MovingPtr<'_, T, Unaligned> {
    #[inline]
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "MovingPtr<Unaligned>({:?})", self.0)
    }
}

impl<'a, T, A: IsAligned> From<MovingPtr<'a, T, A>> for OwningPtr<'a, A> {
    #[inline]
    fn from(value: MovingPtr<'a, T, A>) -> Self {
        // SAFETY: Erasing `T` preserves exclusive access, lifetime and alignment.
        // The new pointer takes over responsibility for the value.
        let ptr = unsafe { OwningPtr::new(value.0.cast::<u8>()) };
        mem::forget(value);
        ptr
    }
}

impl<'a, T> TryFrom<MovingPtr<'a, T, Unaligned>> for MovingPtr<'a, T, Aligned> {
    type Error = MovingPtr<'a, T, Unaligned>;
    #[inline]
    fn try_from(value: MovingPtr<'a, T, Unaligned>) -> Result<Self, Self::Error> {
        let ptr = value.0;
        if ptr.as_ptr().is_aligned() {
            mem::forget(value);
            Ok(MovingPtr(ptr, PhantomData))
        } else {
            Err(value)
        }
    }
}

impl<T> Deref for MovingPtr<'_, T, Aligned> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &Self::Target {
        let ptr = self.0.as_ptr().debug_ensure_aligned();
        // SAFETY: This pointer owns a valid, aligned `T`.
        unsafe { &*ptr }
    }
}

impl<T> DerefMut for MovingPtr<'_, T, Aligned> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        let ptr = self.0.as_ptr().debug_ensure_aligned();
        // SAFETY: We have exclusive access to a valid, aligned `T`.
        unsafe { &mut *ptr }
    }
}

impl<T, A: IsAligned> Drop for MovingPtr<'_, T, A> {
    fn drop(&mut self) {
        // SAFETY: We retain exclusive ownership until the final drop. `A` handles alignment.
        unsafe { A::drop_in_place(self.0.as_ptr()) };
    }
}

impl<'a, A: IsAligned> Ptr<'a, A> {
    /// Borrows a type-erased value.
    ///
    /// # Safety
    /// `inner` must point to an initialized value readable for `'a`, aligned
    /// when `A` is [`Aligned`]. Prevent mutation except through [`UnsafeCell`].
    #[inline]
    pub unsafe fn new(inner: NonNull<u8>) -> Self {
        Self(inner, PhantomData)
    }

    /// Claims exclusive access.
    ///
    /// # Safety
    /// The pointer must be writable with no live references or competing
    /// accesses for the duration of the exclusive borrow.
    #[inline]
    pub unsafe fn assert_unique(self) -> PtrMut<'a, A> {
        PtrMut(self.0, PhantomData)
    }

    /// Restores a shared reference.
    ///
    /// # Safety
    /// `T` must match the erased type and the address must be aligned for `T`,
    /// even with [`Unaligned`].
    #[inline]
    pub unsafe fn deref<T>(self) -> &'a T {
        let ptr = self.as_ptr().cast::<T>().debug_ensure_aligned();
        // SAFETY: The caller ensures the pointee is of type `T` and the pointer can be dereferenced.
        unsafe { &*ptr }
    }

    /// Returns a raw pointer without the lifetime. Prefer [`Self::deref`].
    #[inline]
    pub fn as_ptr(self) -> *const u8 {
        self.0.as_ptr().cast_const()
    }
}

impl<'a, T: ?Sized> From<&'a T> for Ptr<'a> {
    #[inline]
    fn from(val: &'a T) -> Self {
        // SAFETY: The shared borrow establishes validity, lifetime and alignment.
        unsafe { Self::new(NonNull::from(val).cast()) }
    }
}

impl<'a, A: IsAligned> PtrMut<'a, A> {
    /// Borrows a type-erased value exclusively.
    ///
    /// # Safety
    /// `inner` must point to an initialized value with exclusive read and
    /// write access for `'a`, aligned when `A` is [`Aligned`].
    #[inline]
    pub unsafe fn new(inner: NonNull<u8>) -> Self {
        Self(inner, PhantomData)
    }

    /// Takes ownership of the borrowed value.
    ///
    /// # Safety
    /// The caller must have the right to move or drop the value and must
    /// prevent any subsequent access to the vacated slot until reinitialized.
    #[inline]
    pub unsafe fn promote(self) -> OwningPtr<'a, A> {
        OwningPtr(self.0, PhantomData)
    }

    /// Restores a mutable reference.
    ///
    /// # Safety
    /// `T` must match the erased type and the address must be aligned for `T`,
    /// even with [`Unaligned`].
    #[inline]
    pub unsafe fn deref_mut<T>(self) -> &'a mut T {
        let ptr = self.as_ptr().cast::<T>().debug_ensure_aligned();
        // SAFETY: The caller ensures the pointee is of type `T` and the pointer can be dereferenced.
        unsafe { &mut *ptr }
    }

    /// Returns a raw pointer without the lifetime. Prefer [`Self::deref_mut`].
    #[inline]
    pub fn as_ptr(&self) -> *mut u8 {
        self.0.as_ptr()
    }

    /// Gets a [`PtrMut`] from this with a smaller lifetime.
    #[inline]
    pub fn reborrow(&mut self) -> PtrMut<'_, A> {
        // SAFETY: The reborrow cannot outlive our exclusive access.
        unsafe { PtrMut::new(self.0) }
    }

    /// Gets an immutable reference from this mutable reference
    #[inline]
    pub fn as_ref(&self) -> Ptr<'_, A> {
        // SAFETY: The shared borrow prevents mutation through this pointer.
        unsafe { Ptr::new(self.0) }
    }
}

impl<'a, T: ?Sized> From<&'a mut T> for PtrMut<'a> {
    #[inline]
    fn from(val: &'a mut T) -> Self {
        // SAFETY: The mutable borrow establishes exclusive access, lifetime and alignment.
        unsafe { Self::new(NonNull::from(val).cast()) }
    }
}

impl<'a> OwningPtr<'a> {
    /// Shares the conversion across callbacks for the same `T`.
    ///
    /// # Safety
    /// The caller must transfer ownership as required by [`PtrMut::promote`].
    unsafe fn make_internal<T>(temp: &mut ManuallyDrop<T>) -> OwningPtr<'_> {
        // SAFETY: The constraints of `promote` are upheld by caller.
        unsafe { PtrMut::from(&mut *temp).promote() }
    }

    /// Passes ownership to `f`. The callback must move or drop the value to avoid leaking it.
    #[inline]
    pub fn make<T, F: FnOnce(OwningPtr<'_>) -> R, R>(val: T, f: F) -> R {
        let mut val = ManuallyDrop::new(val);
        // SAFETY: `ManuallyDrop` prevents a second drop after the callback takes ownership.
        f(unsafe { Self::make_internal(&mut val) })
    }
}

impl<'a, A: IsAligned> OwningPtr<'a, A> {
    /// Takes ownership of a type-erased value in borrowed storage.
    ///
    /// # Safety
    /// `inner` must point to an initialized value with exclusive read and write
    /// access for `'a`, aligned when `A` is [`Aligned`]. The caller must transfer
    /// the right to move or drop it exactly once.
    #[inline]
    pub unsafe fn new(inner: NonNull<u8>) -> Self {
        Self(inner, PhantomData)
    }

    /// Moves the value out of its storage.
    ///
    /// # Safety
    /// `T` must match the erased type and the address must be aligned for `T`.
    /// For an unaligned address use [`OwningPtr::read_unaligned`].
    #[inline]
    pub unsafe fn read<T>(self) -> T {
        let ptr = self.as_ptr().cast::<T>().debug_ensure_aligned();
        // SAFETY: The caller confirms the type and alignment. This consumes ownership.
        unsafe { ptr.read() }
    }

    /// Casts to a concrete type as a [`MovingPtr`].
    ///
    /// # Safety
    /// - `T` must be the erased pointee type for this [`OwningPtr`].
    #[inline]
    pub unsafe fn cast<T>(self) -> MovingPtr<'a, T, A> {
        MovingPtr(self.0.cast::<T>(), PhantomData)
    }

    /// Drops the value in place.
    ///
    /// # Safety
    /// `T` must match the erased type and the address must be aligned for `T`,
    /// even with [`Unaligned`].
    #[inline]
    pub unsafe fn drop_as<T>(self) {
        let ptr = self.as_ptr().cast::<T>().debug_ensure_aligned();
        // SAFETY: The caller confirms the type and alignment. We own the value.
        unsafe {
            ptr.drop_in_place();
        }
    }

    /// Returns a raw pointer without the lifetime.
    #[inline]
    pub fn as_ptr(&self) -> *mut u8 {
        self.0.as_ptr()
    }

    /// Gets an immutable pointer from this owned pointer.
    #[inline]
    pub fn as_ref(&self) -> Ptr<'_, A> {
        // SAFETY: The shared borrow prevents mutation or transfer of ownership.
        unsafe { Ptr::new(self.0) }
    }

    /// Gets a mutable pointer from this owned pointer.
    #[inline]
    pub fn as_mut(&mut self) -> PtrMut<'_, A> {
        // SAFETY: The exclusive borrow prevents competing access or transfer.
        unsafe { PtrMut::new(self.0) }
    }
}

impl<'a> OwningPtr<'a, Unaligned> {
    /// Consumes the [`OwningPtr`] to obtain ownership of the underlying data of type `T`.
    ///
    /// # Safety
    /// - `T` must be the erased pointee type for this [`OwningPtr`].
    pub unsafe fn read_unaligned<T>(self) -> T {
        let ptr = self.as_ptr().cast::<T>();
        // SAFETY: The caller confirms the type. The read accepts any alignment.
        unsafe { ptr.read_unaligned() }
    }
}

/// A borrowed slice whose length is stored only with `debug_assertions`.
/// The caller must track bounds and uphold aliasing rules in every build.
pub struct ThinSlicePtr<'a, T> {
    ptr: NonNull<T>,
    #[cfg(debug_assertions)]
    len: usize,
    _marker: PhantomData<&'a [T]>,
}

impl<'a, T> ThinSlicePtr<'a, T> {
    #[inline]
    fn range_len(&self, range: &Range<usize>) -> usize {
        #[cfg(debug_assertions)]
        assert!(
            range.start <= range.end && range.end <= self.len,
            "invalid slice range {range:?} for length {}",
            self.len
        );
        range.end - range.start
    }

    /// Borrows the element at `index`.
    ///
    /// # Safety
    /// `index` must be in bounds with no conflicting access for `'a`.
    #[inline]
    pub unsafe fn get_unchecked(&self, index: usize) -> &'a T {
        // The length only exists with debug assertions enabled.
        #[cfg(debug_assertions)]
        assert!(index < self.len, "tried to index out-of-bounds of a slice");

        // SAFETY: The caller guarantees an in-bounds index and shared access.
        unsafe { &*self.ptr.add(index).as_ptr() }
    }

    /// Borrows the first `len` elements.
    ///
    /// # Safety
    /// `len` must fit the original slice. Prevent mutable aliases for `'a`.
    pub unsafe fn as_slice_unchecked(&self, len: usize) -> &'a [T] {
        #[cfg(debug_assertions)]
        assert!(len <= self.len, "tried to create an out-of-bounds slice");

        // SAFETY: The shared prefix lies within the original slice.
        unsafe { core::slice::from_raw_parts(self.ptr.as_ptr(), len) }
    }

    /// Borrows a subslice.
    ///
    /// # Safety
    /// Ensure `start <= end <= original length` and no mutable aliases for `'a`.
    pub unsafe fn slice_unchecked(&self, range: Range<usize>) -> &'a [T] {
        let len = self.range_len(&range);
        // SAFETY: The caller guarantees a valid range with shared access.
        unsafe { core::slice::from_raw_parts(self.ptr.as_ptr().add(range.start), len) }
    }
}

impl<'a, T> ThinSlicePtr<'a, UnsafeCell<T>> {
    /// Mutably borrows the first `len` elements.
    ///
    /// # Safety
    /// `len` must fit the original slice. Ensure exclusive access for `'a`.
    pub unsafe fn as_mut_slice_unchecked(&self, len: usize) -> &'a mut [T] {
        #[cfg(debug_assertions)]
        assert!(len <= self.len, "tried to create an out-of-bounds slice");

        // SAFETY: The caller grants exclusive access to this in-bounds prefix.
        unsafe { core::slice::from_raw_parts_mut(UnsafeCell::raw_get(self.ptr.as_ptr()), len) }
    }

    /// Mutably borrows a subslice.
    ///
    /// # Safety
    /// Ensure `start <= end <= original length` and exclusive access for `'a`.
    pub unsafe fn slice_mut_unchecked(&self, range: Range<usize>) -> &'a mut [T] {
        let len = self.range_len(&range);
        // SAFETY: The caller grants exclusive access to this in-bounds range.
        unsafe {
            core::slice::from_raw_parts_mut(
                UnsafeCell::raw_get(self.ptr.as_ptr().add(range.start)),
                len,
            )
        }
    }

    /// Returns a slice pointer to the underlying type `T`.
    pub fn cast(&self) -> ThinSlicePtr<'a, T> {
        ThinSlicePtr {
            // SAFETY: `self.ptr` is non null hence `UnsafeCell::raw_get` always returns a non null pointer
            ptr: unsafe { NonNull::new_unchecked(UnsafeCell::raw_get(self.ptr.as_ptr())) },
            #[cfg(debug_assertions)]
            len: self.len,
            _marker: PhantomData,
        }
    }
}

impl<'a, T> Clone for ThinSlicePtr<'a, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T> Copy for ThinSlicePtr<'a, T> {}

impl<'a, T> From<&'a [T]> for ThinSlicePtr<'a, T> {
    #[inline]
    fn from(slice: &'a [T]) -> Self {
        let ptr = slice.as_ptr().cast_mut().debug_ensure_aligned();

        Self {
            // SAFETY: A reference can never be null.
            ptr: unsafe { NonNull::new_unchecked(ptr) },
            #[cfg(debug_assertions)]
            len: slice.len(),
            _marker: PhantomData,
        }
    }
}

mod private {
    use core::cell::UnsafeCell;

    pub trait SealedUnsafeCell {}
    impl<T> SealedUnsafeCell for &UnsafeCell<T> {}
}

/// Borrows or reads the contents of an [`UnsafeCell`].
pub trait UnsafeCellDeref<'a, T>: private::SealedUnsafeCell {
    /// # Safety
    /// Ensure exclusive access to the contents for `'a`, including across threads.
    unsafe fn deref_mut(self) -> &'a mut T;

    /// # Safety
    /// Prevent mutable aliases and concurrent writes for `'a`.
    unsafe fn deref(self) -> &'a T;

    /// Returns a copy of the contained value.
    ///
    /// # Safety
    /// Prevent mutable aliases and concurrent writes during the read.
    unsafe fn read(self) -> T
    where
        T: Copy;
}

impl<'a, T> UnsafeCellDeref<'a, T> for &'a UnsafeCell<T> {
    #[inline]
    unsafe fn deref_mut(self) -> &'a mut T {
        // SAFETY: The caller upholds the alias rules.
        unsafe { &mut *self.get() }
    }
    #[inline]
    unsafe fn deref(self) -> &'a T {
        // SAFETY: The caller upholds the alias rules.
        unsafe { &*self.get() }
    }

    #[inline]
    unsafe fn read(self) -> T
    where
        T: Copy,
    {
        // SAFETY: The caller upholds the alias rules.
        unsafe { self.get().read() }
    }
}

trait DebugEnsureAligned {
    fn debug_ensure_aligned(self) -> Self;
}

// Miri already checks alignment when forming references.
impl<T> DebugEnsureAligned for *mut T {
    #[inline]
    #[cfg_attr(all(debug_assertions, not(miri)), track_caller)]
    fn debug_ensure_aligned(self) -> Self {
        #[cfg(all(debug_assertions, not(miri)))]
        assert!(
            self.is_aligned(),
            "pointer is not aligned. Address {:p} does not have alignment {} for type {}",
            self,
            align_of::<T>(),
            core::any::type_name::<T>()
        );
        self
    }
}

impl<T> DebugEnsureAligned for *const T {
    #[inline]
    #[cfg_attr(all(debug_assertions, not(miri)), track_caller)]
    fn debug_ensure_aligned(self) -> Self {
        #[cfg(all(debug_assertions, not(miri)))]
        self.cast_mut().debug_ensure_aligned();
        self
    }
}

/// Shadows an owned local with a [`MovingPtr`]. Use `move_as_ptr!(value)` as a statement.
#[macro_export]
macro_rules! move_as_ptr {
    ($value: ident) => {
        let mut $value = ::core::mem::MaybeUninit::new($value);
        // SAFETY: Shadowing hides the initialized slot. `MaybeUninit` leaves the
        // value to be dropped or moved exactly once by the new pointer.
        let $value = unsafe { $crate::foundation::ptr::MovingPtr::from_value(&mut $value) };
    };
}

/// Helper macro used by [`deconstruct_moving_ptr`] to extract
/// the pattern from `field: pattern` or `field` shorthand.
#[macro_export]
#[doc(hidden)]
macro_rules! get_pattern {
    ($field_index:tt) => {
        $field_index
    };
    ($field_index:tt: $pattern:pat) => {
        $pattern
    };
}

/// Splits a [`MovingPtr`] into field owners without dropping the parent.
/// Use named fields for structs, numeric fields for tuple structs and
/// `tuple` for tuples. Wrap the name in `MaybeUninit::<...>` when projecting
/// potentially uninitialized fields.
///
/// ```
/// use falx_runtime::foundation::ptr::{move_as_ptr, deconstruct_moving_ptr};
///
/// let pair = (String::from("hello"), 7);
/// move_as_ptr!(pair);
/// deconstruct_moving_ptr!({ let tuple { 0: text, 1: number } = pair; });
/// assert_eq!(text.read(), "hello");
/// assert_eq!(number.read(), 7);
/// ```
#[macro_export]
macro_rules! deconstruct_moving_ptr {
    ({ let tuple { $($field_index:tt: $pattern:pat),* $(,)? } = $ptr:expr ;}) => {
        // Require an owned pointer so `forget` consumes the parent.
        let mut ptr: $crate::foundation::ptr::MovingPtr<_, _> = $ptr;
        let _ = || {
            let value = &mut *ptr;
            // Borrowing every field at once checks uniqueness and alignment.
            ::core::hint::black_box(($(&mut value.$field_index,)*));
            // Assignment checks the tuple type and arity.
            fn unreachable<T>(_index: usize) -> T {
                ::core::unreachable!()
            }
            *value = ($(unreachable($field_index),)*);
        };
        // SAFETY: The uncalled closure checks the field projections are distinct
        // and aligned. Each address lies in the parent, which we immediately forget.
        $(let $pattern = unsafe { ptr.move_field(|f| &raw mut (*f).$field_index) };)*
        #[expect(clippy::mem_forget, reason = "`deconstruct_moving_ptr` needs to forget the `MovingPtr` due to its safety requirements.")]
        ::core::mem::forget(ptr);
    };
    ({ let MaybeUninit::<tuple> { $($field_index:tt: $pattern:pat),* $(,)? } = $ptr:expr ;}) => {
        // Require an owned pointer so `forget` consumes the parent.
        let mut ptr: $crate::foundation::ptr::MovingPtr<::core::mem::MaybeUninit<_>, _> = $ptr;
        let _ = || {
            // SAFETY: This closure is never called
            let value = unsafe { ptr.assume_init_mut() };
            // Borrowing every field at once checks uniqueness and alignment.
            ::core::hint::black_box(($(&mut value.$field_index,)*));
            // Assignment checks the tuple type and arity.
            fn unreachable<T>(_index: usize) -> T {
                ::core::unreachable!()
            }
            *value = ($(unreachable($field_index),)*);
        };
        // SAFETY: The uncalled closure checks the field projections are distinct
        // and aligned. Each address lies in the parent, which we immediately forget.
        $(let $pattern = unsafe { ptr.move_maybe_uninit_field(|f| &raw mut (*f).$field_index) };)*
        #[expect(clippy::mem_forget, reason = "`deconstruct_moving_ptr` needs to forget the `MovingPtr` due to its safety requirements.")]
        ::core::mem::forget(ptr);
    };
    ({ let $struct_name:ident { $($field_index:tt$(: $pattern:pat)?),* $(,)? } = $ptr:expr ;}) => {
        // Require an owned pointer so `forget` consumes the parent.
        let mut ptr: $crate::foundation::ptr::MovingPtr<_, _> = $ptr;
        let _ = || {
            let value = &mut *ptr;
            // Destructuring checks that all fields belong to this struct.
            let $struct_name { $($field_index: _),* } = value;
            // Simultaneous borrows check uniqueness and alignment.
            ::core::hint::black_box(($(&mut value.$field_index),*));
            // Rule out implicit dereferencing to the struct.
            let value: *mut _ = value;
            // SAFETY: This closure is never called
            $struct_name { ..unsafe { value.read() } };
        };
        // SAFETY: The uncalled closure checks the field projections are distinct
        // and aligned. Each address lies in the parent, which we immediately forget.
        $(let $crate::get_pattern!($field_index$(: $pattern)?) = unsafe { ptr.move_field(|f| &raw mut (*f).$field_index) };)*
        #[expect(clippy::mem_forget, reason = "`deconstruct_moving_ptr` needs to forget the `MovingPtr` due to its safety requirements.")]
        ::core::mem::forget(ptr);
    };
    ({ let MaybeUninit::<$struct_name:ident> { $($field_index:tt$(: $pattern:pat)?),* $(,)? } = $ptr:expr ;}) => {
        // Require an owned pointer so `forget` consumes the parent.
        let mut ptr: $crate::foundation::ptr::MovingPtr<::core::mem::MaybeUninit<_>, _> = $ptr;
        let _ = || {
            // SAFETY: This closure is never called
            let value = unsafe { ptr.assume_init_mut() };
            // Destructuring checks that all fields belong to this struct.
            let $struct_name { $($field_index: _),* } = value;
            // Simultaneous borrows check uniqueness and alignment.
            ::core::hint::black_box(($(&mut value.$field_index),*));
            // Rule out implicit dereferencing to the struct.
            let value: *mut _ = value;
            // SAFETY: This closure is never called
            $struct_name { ..unsafe { value.read() } };
        };
        // SAFETY: The uncalled closure checks the field projections are distinct
        // and aligned. Each address lies in the parent, which we immediately forget.
        $(let $crate::get_pattern!($field_index$(: $pattern)?) = unsafe { ptr.move_maybe_uninit_field(|f| &raw mut (*f).$field_index) };)*
        #[expect(clippy::mem_forget, reason = "`deconstruct_moving_ptr` needs to forget the `MovingPtr` due to its safety requirements.")]
        ::core::mem::forget(ptr);
    };
}

#[cfg(test)]
mod tests {
    use super::{ThinSlicePtr, UnsafeCell};

    #[test]
    fn thin_slice_ranges_include_the_end_boundary() {
        let cells = [1, 2, 3].map(UnsafeCell::new);
        let ptr = ThinSlicePtr::from(cells.as_slice());
        // SAFETY: Only the tail is written, before any shared access.
        unsafe { ptr.slice_mut_unchecked(1..3) }.fill(4);
        let values = ptr.cast();
        // SAFETY: Both ranges are in bounds and the mutable borrow has ended.
        unsafe {
            assert_eq!(values.slice_unchecked(0..3), [1, 4, 4]);
            assert!(values.slice_unchecked(3..3).is_empty());
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "invalid slice range")]
    fn rejects_out_of_bounds_range() {
        ThinSlicePtr::from([1, 2].as_slice()).range_len(&(1..3));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "invalid slice range")]
    fn rejects_reversed_range() {
        ThinSlicePtr::from([1, 2].as_slice()).range_len(&core::ops::Range { start: 2, end: 1 });
    }
}
