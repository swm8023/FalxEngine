use crate::project::{Project, json_string};
use falx_runtime::{
    fileloader::ObjectData,
    foundation::{CameraPose, Error, Result, Transform, ensure},
};
use std::collections::VecDeque;

pub struct Editor {
    pub project: Project,
    undo: VecDeque<Project>,
    redo: Vec<Project>,
    saved: Vec<u8>,
}
impl Editor {
    pub fn new(project: Project) -> Self {
        Self {
            project,
            undo: VecDeque::new(),
            redo: Vec::new(),
            saved: Vec::new(),
        }
    }
    pub fn dirty(&self) -> bool {
        self.project.encode().is_ok_and(|v| v != self.saved)
    }
    pub fn acknowledge_save(&mut self, bytes: Vec<u8>) -> Result<()> {
        Project::decode(&bytes)?;
        self.saved = bytes;
        Ok(())
    }
    pub fn transaction(&mut self, change: impl FnOnce(&mut Project) -> Result<()>) -> Result<()> {
        let mut next = self.project.clone();
        change(&mut next)?;
        next.encode()?;
        if next == self.project {
            return Ok(());
        }
        if self.undo.len() == 64 {
            self.undo.pop_front();
        }
        self.undo
            .push_back(std::mem::replace(&mut self.project, next));
        self.redo.clear();
        Ok(())
    }
    pub fn add(&mut self, primitive: u32) -> Result<()> {
        self.transaction(|p| {
            ensure(primitive <= 1, "invalid primitive")?;
            let id = p
                .scene
                .objects
                .iter()
                .map(|o| o.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| Error("object id exhausted".into()))?;
            p.scene.objects.push(ObjectData {
                id,
                name: format!("{} {id}", if primitive == 0 { "Cube" } else { "Plane" }),
                primitive,
                transform: Transform {
                    translation: [0., 0.5, 0.],
                    ..Default::default()
                },
                color: [0.8, 0.48, 0.25, 1.],
            });
            Ok(())
        })
    }
    pub fn remove(&mut self, id: u32) -> Result<()> {
        self.transaction(|p| {
            let pos = p
                .scene
                .objects
                .iter()
                .position(|o| o.id == id)
                .ok_or_else(|| Error("object missing".into()))?;
            p.scene.objects.remove(pos);
            if let Some(assets) = &mut p.scene.assets {
                std::sync::Arc::make_mut(assets)
                    .object_materials
                    .remove(&id);
            }
            Ok(())
        })
    }
    pub fn transform(&mut self, id: u32, value: Transform) -> Result<()> {
        self.transaction(|p| {
            p.scene
                .objects
                .iter_mut()
                .find(|o| o.id == id)
                .ok_or_else(|| Error("object missing".into()))?
                .transform = value;
            Ok(())
        })
    }
    pub fn color(&mut self, id: u32, value: [f32; 4]) -> Result<()> {
        self.transaction(|p| {
            p.scene
                .objects
                .iter_mut()
                .find(|o| o.id == id)
                .ok_or_else(|| Error("object missing".into()))?
                .color = value;
            Ok(())
        })
    }
    pub fn camera(&mut self, value: CameraPose) -> Result<()> {
        self.transaction(|p| {
            p.scene.camera = value;
            Ok(())
        })
    }
    pub fn undo(&mut self) {
        if let Some(project) = self.undo.pop_back() {
            self.redo
                .push(std::mem::replace(&mut self.project, project));
        }
    }
    pub fn redo(&mut self) {
        if let Some(project) = self.redo.pop() {
            self.undo
                .push_back(std::mem::replace(&mut self.project, project));
        }
    }
    pub fn state_json(&self) -> String {
        let objects=self.project.scene.objects.iter().map(|o|format!(
            "{{\"id\":{},\"name\":{},\"primitive\":{},\"position\":{:?},\"rotation\":{:?},\"scale\":{:?},\"color\":{:?}}}",
            o.id,json_string(&o.name),o.primitive,o.transform.translation,o.transform.rotation,o.transform.scale,o.color)).collect::<Vec<_>>().join(",");
        let c = self.project.scene.camera;
        format!(
            "{{\"name\":{},\"dirty\":{},\"undo\":{},\"redo\":{},\"objects\":[{}],\"eye\":{:?},\"lookAt\":{:?}}}",
            json_string(&self.project.name),
            self.dirty(),
            !self.undo.is_empty(),
            !self.redo.is_empty(),
            objects,
            c.eye,
            c.look_at
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_saved_state_and_failed_edits_are_transactional() {
        let mut editor = Editor::new(Project::new("测试工程"));
        let saved = editor.project.encode().unwrap();
        editor.acknowledge_save(saved.clone()).unwrap();
        assert!(!editor.dirty());
        editor.add(0).unwrap();
        assert!(editor.dirty());
        editor.undo();
        assert!(!editor.dirty());
        editor.redo();
        assert!(editor.dirty());
        let before = editor.project.clone();
        assert!(
            editor
                .transform(
                    1,
                    Transform {
                        scale: [0.; 3],
                        ..Default::default()
                    }
                )
                .is_err()
        );
        assert_eq!(editor.project, before);
        editor.acknowledge_save(saved).unwrap();
        assert!(
            editor.dirty(),
            "save acknowledgement must retain edits made during IO"
        );
        assert_eq!(
            Project::decode(&editor.project.encode().unwrap()).unwrap(),
            editor.project
        );
    }
}
