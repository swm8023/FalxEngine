use super::{CompiledTable, GroupId, Slot, SlotValue, table::Layout, value::Sample};
use crate::foundation::{Error, Result, ensure};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Debug)]
pub(super) struct Layer {
    pub key: String,
    pub priority: i32,
    pub weight: f32,
    pub fields: BTreeMap<(GroupId, usize), Sample>,
}

/// World or view owned temporary values. One stable key controls a layer of
/// fields. Releasing it never restores captured values from an earlier frame.
#[derive(Clone, Debug)]
pub struct Overrides {
    pub(super) layout: Arc<Layout>,
    pub(super) layers: Vec<Layer>,
}

impl CompiledTable {
    pub fn overrides(&self) -> Overrides {
        Overrides {
            layout: self.layout.clone(),
            layers: Vec::new(),
        }
    }
}

fn checked_weight(weight: f32) -> Result<f32> {
    ensure(weight.is_finite(), "non-finite override weight")?;
    Ok(weight.clamp(0., 1.))
}

impl Overrides {
    /// Priority and weight apply to every field owned by this source.
    pub fn set<T: SlotValue>(
        &mut self,
        source: &str,
        priority: i32,
        weight: f32,
        slot: Slot<T>,
        value: T,
    ) -> Result<()> {
        ensure(!source.trim().is_empty(), "empty override key")?;
        let weight = checked_weight(weight)?;
        let field = self.layout.field(slot)?;
        let value = value.into_value();
        field
            .validate_value(&value)
            .map_err(|e| Error(format!("override '{source}' field '{}': {e}", field.key)))?;
        let layer = if let Some(i) = self.layers.iter().position(|l| l.key == source) {
            &mut self.layers[i]
        } else {
            self.layers.push(Layer {
                key: source.into(),
                priority,
                weight,
                fields: BTreeMap::new(),
            });
            self.layers.last_mut().unwrap()
        };
        layer
            .fields
            .insert((slot.group, slot.index), Sample::from_validated(field, &value));
        layer.weight = weight;
        layer.priority = priority;
        self.layers
            .sort_by(|a, b| (a.priority, &a.key).cmp(&(b.priority, &b.key)));
        Ok(())
    }

    pub fn set_weight(&mut self, source: &str, weight: f32) -> Result<()> {
        let layer = self
            .layers
            .iter_mut()
            .find(|l| l.key == source)
            .ok_or_else(|| Error(format!("unknown override '{source}'")))?;
        layer.weight = checked_weight(weight)?;
        Ok(())
    }

    pub fn release(&mut self, source: &str) -> bool {
        let n = self.layers.len();
        self.layers.retain(|l| l.key != source);
        self.layers.len() != n
    }
}
