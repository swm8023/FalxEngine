//! A reversible edit contains only old values, removed rows and newly created IDs.
//! Hierarchy order lives in the hierarchy component, so undo needs no second order list.
use super::{DirectoryProject, Error, Record, Result, SceneToml, Value, ensure};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone)]
pub(super) struct SceneChange {
    pub(super) previous: SceneToml,
    pub(super) added: BTreeSet<u32>,
    pub(super) fields: BTreeMap<(u32, String), Option<Value>>,
}

impl SceneChange {
    /// Preview commands may edit several components (e.g. changing the main camera).
    /// Keep the value before the first edit of each key until the gesture commits.
    pub(super) fn commit(
        project: &mut DirectoryProject,
        before: SceneToml,
        after: SceneToml,
        revision: Option<String>,
        preview: Option<&Self>,
    ) -> Result<Self> {
        let mut fields = preview.map(|p| p.fields.clone()).unwrap_or_default();
        let mut rows: BTreeMap<u32, &Record> =
            after.entities.iter().map(|row| (row.id, row)).collect();
        let mut deleted = BTreeSet::new();
        for old in &before.entities {
            let Some(new) = rows.remove(&old.id) else {
                deleted.insert(old.id);
                continue;
            };
            if old == new {
                continue;
            }
            for key in old.components.keys().chain(
                new.components
                    .keys()
                    .filter(|key| !old.components.contains_key(*key)),
            ) {
                let from = old.components.get(key);
                let to = new.components.get(key);
                if from == to {
                    continue;
                }
                let key = (old.id, key.clone());
                let original = fields.entry(key.clone()).or_insert_with(|| from.cloned());
                if original.as_ref() == to {
                    fields.remove(&key);
                }
            }
        }
        let added: BTreeSet<_> = rows.into_keys().collect();
        if preview.is_some() {
            ensure(
                added.is_empty() && deleted.is_empty(),
                "component preview cannot add or delete entities",
            )?;
        }
        let mut previous = project.apply_scene(before, after, revision)?;
        previous.entities.retain(|row| deleted.contains(&row.id));
        previous.entities.shrink_to_fit();
        Ok(Self {
            previous,
            added,
            fields,
        })
    }

    pub(super) fn restore(mut self, current: &SceneToml) -> Result<SceneToml> {
        self.previous.entities.extend(
            current
                .entities
                .iter()
                .filter(|row| !self.added.contains(&row.id))
                .cloned(),
        );
        let mut rows: BTreeMap<_, _> = self
            .previous
            .entities
            .iter_mut()
            .map(|r| (r.id, r))
            .collect();
        for ((id, key), value) in self.fields {
            let row = rows
                .get_mut(&id)
                .ok_or_else(|| Error(format!("missing undo target {id}")))?;
            if let Some(value) = value {
                row.components.insert(key, value);
            } else {
                row.components.remove(&key);
            }
        }
        self.previous.normalize()?;
        Ok(self.previous)
    }
}
