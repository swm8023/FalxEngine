use super::{Batch, Column, Encoding};
use crate::{
    fileloader::{
        cooked::MAX_COOKED_ENTRY,
        ecs_asset::{ComponentFields, FalxComponent},
    },
    foundation::{
        Error, Result,
        binary::{Reader, Writer},
        ensure,
    },
};

/// Packed, little-endian wire value. No native-layout or pointer-sized fallback.
/// The derive writes persistent fields in declaration order. Bump the component
/// version whenever their wire interpretation changes.
pub trait FixedRow: Sized {
    const WIDTH: usize;
    fn write(&self, out: &mut Writer);
    fn read(input: &mut Reader<'_>) -> Result<Self>;
    fn validate_fields(input: &mut Reader<'_>) -> Result<()> {
        Self::read(input).map(drop)
    }
}

macro_rules! scalar {
    ($($ty:ty => $width:literal),*) => {$(
        impl FixedRow for $ty {
            const WIDTH: usize = $width;
            fn write(&self, out: &mut Writer) {
                out.bytes(&self.to_le_bytes());
            }
            fn read(input: &mut Reader<'_>) -> Result<Self> {
                Ok(Self::from_le_bytes(input.fixed()?))
            }
        }
    )*};
}
scalar!(u8 => 1, i8 => 1, u16 => 2, i16 => 2, u32 => 4, i32 => 4, u64 => 8, i64 => 8);

macro_rules! checked_scalar {
    ($ty:ident, $width:literal) => {
        impl FixedRow for $ty {
            const WIDTH: usize = $width;
            fn write(&self, out: &mut Writer) {
                out.$ty(*self);
            }
            fn read(input: &mut Reader<'_>) -> Result<Self> {
                input.$ty()
            }
        }
    };
}
checked_scalar!(f32, 4);
checked_scalar!(f64, 8);
checked_scalar!(bool, 1);

impl<T: FixedRow + Copy + Default, const N: usize> FixedRow for [T; N] {
    const WIDTH: usize = T::WIDTH * N;
    fn write(&self, out: &mut Writer) {
        for item in self {
            item.write(out);
        }
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        let mut values = [T::default(); N];
        for value in &mut values {
            *value = T::read(input)?;
        }
        Ok(values)
    }
}

impl Encoding {
    pub const fn fixed<T: FixedRow>() -> Self {
        Self::Fixed {
            width: T::WIDTH,
            validate: |row, _| {
                let mut input = Reader::new(row);
                T::validate_fields(&mut input)?;
                input.done()
            },
        }
    }
}

pub fn pack_fixed<T: FixedRow>(rows: &[T]) -> Result<Vec<u8>> {
    let len = rows
        .len()
        .checked_mul(T::WIDTH)
        .filter(|&n| T::WIDTH != 0 && n as u64 <= MAX_COOKED_ENTRY)
        .ok_or_else(|| Error("invalid fixed column size".into()))?;
    let mut out = Writer(Vec::with_capacity(len));
    for row in rows {
        row.write(&mut out);
    }
    ensure(out.0.len() == len, "incorrect fixed row width")?;
    Ok(out.0)
}

impl Column<'_> {
    pub fn fixed<T: ComponentFields + FixedRow>(rows: &[T]) -> Result<Self> {
        Ok(Self::new(T::Component::KEY, pack_fixed(rows)?))
    }

    pub fn read_fixed<T: ComponentFields + FixedRow>(&self) -> Result<Vec<T>> {
        self.read_fixed_into::<T, T>()
    }

    /// Decode directly into the final column, including when field and ECS
    /// types differ. A failed read drops the already initialized prefix.
    pub(in crate::fileloader::world_format) fn read_fixed_into<
        T: ComponentFields + FixedRow,
        U: From<T>,
    >(
        &self,
    ) -> Result<Vec<U>> {
        ensure(self.key == T::Component::KEY, "wrong fixed component type")?;
        ensure(
            T::WIDTH != 0 && self.data.len().is_multiple_of(T::WIDTH),
            "invalid fixed column length",
        )?;
        let rows = self.data.chunks_exact(T::WIDTH);
        let mut values = Vec::with_capacity(rows.len());
        for row in rows {
            let mut input = Reader::new(row);
            let value = T::read(&mut input)?;
            input.done()?;
            values.push(U::from(value));
        }
        Ok(values)
    }
}

impl Batch<'_> {
    /// Start a numeric batch with just IDs and a single packed component.
    pub fn fixed<T: ComponentFields + FixedRow>(ids: Vec<u32>, rows: &[T]) -> Result<Self> {
        ensure(ids.len() == rows.len(), "ID and column counts differ")?;
        Ok(Self {
            ids,
            columns: vec![Column::fixed(rows)?],
        })
    }
}

/// A variable column contains count + 1 little-endian u32 offsets relative
/// to the row bytes. Adjacent equal offsets represent an empty value.
pub fn pack_variable(rows: &[&[u8]]) -> Result<Vec<u8>> {
    let mut len = offset_bytes(rows.len())?;
    let mut out = Writer::default();
    out.u32(0);
    let mut end = 0;
    for row in rows {
        len = len
            .checked_add(row.len())
            .filter(|&n| n as u64 <= MAX_COOKED_ENTRY)
            .ok_or_else(|| Error("oversize variable column".into()))?;
        end += row.len() as u32;
        out.u32(end);
    }
    out.0.reserve(end as usize);
    for row in rows {
        out.bytes(row);
    }
    Ok(out.0)
}

fn offset_bytes(count: usize) -> Result<usize> {
    count
        .checked_add(1)
        .and_then(|n| n.checked_mul(4))
        .filter(|&n| n as u64 <= MAX_COOKED_ENTRY)
        .ok_or_else(|| Error("variable offset count overflow".into()))
}

pub fn variable_rows(data: &[u8], count: usize) -> Result<impl ExactSizeIterator<Item = &[u8]>> {
    let (index, values) = data
        .split_at_checked(offset_bytes(count)?)
        .ok_or_else(|| Error("truncated variable offsets".into()))?;
    let offsets = index.as_chunks::<4>().0;
    let offset = |b: &[u8; 4]| u32::from_le_bytes(*b) as usize;
    ensure(
        offset(&offsets[0]) == 0
            && offset(&offsets[count]) == values.len()
            && offsets.windows(2).all(|w| offset(&w[0]) <= offset(&w[1])),
        "invalid variable offsets",
    )?;
    Ok(offsets
        .windows(2)
        .map(move |w| &values[offset(&w[0])..offset(&w[1])]))
}
