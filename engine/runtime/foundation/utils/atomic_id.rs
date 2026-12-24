/// Creates nonzero IDs from a separate process-wide counter per type.
#[macro_export]
macro_rules! define_atomic_id {
    ($id:ident) => {
        #[derive(Copy, Clone, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
        pub struct $id(::core::num::NonZeroU32);

        impl $id {
            #[allow(clippy::new_without_default)]
            pub fn new() -> Self {
                use ::core::sync::atomic::{AtomicU32, Ordering::Relaxed};
                static LAST: AtomicU32 = AtomicU32::new(0);
                let last = LAST
                    .try_update(Relaxed, Relaxed, |n| n.checked_add(1))
                    .expect(concat!("exhausted IDs for ", stringify!($id)));
                Self(::core::num::NonZeroU32::new(last + 1).unwrap())
            }
        }

        impl ::core::convert::From<$id> for ::core::num::NonZeroU32 {
            fn from(id: $id) -> Self {
                id.0
            }
        }

        impl ::core::convert::From<::core::num::NonZeroU32> for $id {
            fn from(value: ::core::num::NonZeroU32) -> Self {
                Self(value)
            }
        }
    };
}
