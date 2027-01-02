//! Project request shared by render.toml, boot.json and the renderer API.
use crate::foundation::{Result, ensure};
use serde::{Deserialize, Serialize, de, ser::SerializeStruct};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SunCascades {
    pub count: u8,
    /// Metres along the primary camera axis.
    pub distance: f32,
    /// Fraction of each interval used for blending or the final fade.
    pub overlap: f32,
}

impl Default for SunCascades {
    fn default() -> Self {
        Self {
            count: 1,
            distance: 100.,
            overlap: 0.1,
        }
    }
}

impl SunCascades {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<()> {
        Self::checked(self.count, self.distance, self.overlap.into()).map(|_| ())
    }

    // Distance must survive conversion to f32. Check the supplied ratio before
    // narrowing so e.g. 0.500000001 cannot round into the accepted interval.
    fn checked(count: u8, distance: f32, overlap: f64) -> Result<Self> {
        ensure(
            matches!(count, 1 | 2 | 4),
            "sun_cascades.count must be 1, 2 or 4",
        )?;
        ensure(
            distance.is_finite() && distance > 0.,
            "sun_cascades.distance must be a finite positive f32",
        )?;
        ensure(
            (0.0..=0.5).contains(&overlap),
            "sun_cascades.overlap must be in [0, 0.5]",
        )?;
        Ok(Self {
            count,
            distance,
            overlap: overlap as f32,
        })
    }
}

// Signed releases serialize and deserialize the nested boot directly.
impl Serialize for SunCascades {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> std::result::Result<S::Ok, S::Error> {
        self.validate().map_err(serde::ser::Error::custom)?;
        let mut fields = ser.serialize_struct("SunCascades", 3)?;
        fields.serialize_field("count", &self.count)?;
        fields.serialize_field("distance", &self.distance)?;
        fields.serialize_field("overlap", &self.overlap)?;
        fields.end()
    }
}

impl<'de> Deserialize<'de> for SunCascades {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        // Accept only a named table. Positional arrays and explicit nulls
        // must never be mistaken for omitted values.
        struct Table;
        impl<'de> de::Visitor<'de> for Table {
            type Value = SunCascades;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a sun_cascades table")
            }

            fn visit_map<M: de::MapAccess<'de>>(
                self,
                mut fields: M,
            ) -> std::result::Result<Self::Value, M::Error> {
                let (mut count, mut distance, mut overlap) = (None, None, None);
                while let Some(key) = fields.next_key::<String>()? {
                    match key.as_str() {
                        "count" if count.is_none() => count = Some(fields.next_value()?),
                        "distance" if distance.is_none() => distance = Some(fields.next_value()?),
                        "overlap" if overlap.is_none() => overlap = Some(fields.next_value()?),
                        "count" | "distance" | "overlap" => {
                            return Err(de::Error::custom(format!("duplicate sun_cascades.{key}")));
                        }
                        _ => {
                            fields.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }
                let defaults = SunCascades::default();
                SunCascades::checked(
                    count.unwrap_or(defaults.count),
                    distance.unwrap_or(defaults.distance),
                    overlap.unwrap_or(defaults.overlap.into()),
                )
                .map_err(de::Error::custom)
            }
        }
        de.deserialize_map(Table)
    }
}
