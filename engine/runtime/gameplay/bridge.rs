//! Validate a candidate before retiring the old selection. Libraries and table
//! slots can stay resident for ECS interners without remaining callable by Play.
use super::{GameplayFactory, volume::VolumeExport};
use crate::{fileloader::volume::VolumeRegistry, foundation::Result};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

/// Captured with PlayConfig, including configurations awaiting an async mount.
#[derive(Clone, Debug)]
pub struct Module {
    pub(super) factory: GameplayFactory,
    pub(super) registry: Arc<VolumeRegistry>,
    live: Arc<AtomicBool>,
}

impl Module {
    pub(super) fn is_live(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }
}

// Native stream bootstrap passes a factory between threads. Keep only owned
// data alongside each immutable, resident module, never source accessor pointers.
static DESCRIPTIONS: Mutex<BTreeMap<usize, Arc<VolumeRegistry>>> = Mutex::new(BTreeMap::new());

thread_local! {
    static PROJECT: RefCell<Option<Module>> = const { RefCell::new(None) };
}

fn register(factory: GameplayFactory, export: VolumeExport) -> Result<()> {
    let registry = export.validate()?;
    DESCRIPTIONS
        .lock()
        .unwrap()
        .insert(factory as usize, Arc::new(registry));
    Ok(())
}

pub fn install_project(factory: GameplayFactory, export: VolumeExport) -> Result<()> {
    register(factory, export)?;
    set_factory(Some(factory));
    Ok(())
}

pub fn set_factory(factory: Option<GameplayFactory>) {
    let next = factory.map(|factory| Module {
        factory,
        registry: DESCRIPTIONS
            .lock()
            .unwrap()
            .get(&(factory as usize))
            .cloned()
            .unwrap_or_default(),
        live: Arc::new(AtomicBool::new(true)),
    });
    PROJECT.with_borrow_mut(|selection| {
        if let Some(old) = selection.take() {
            old.live.store(false, Ordering::Release);
        }
        *selection = next;
    });
}

pub(super) fn selection() -> Option<Module> {
    PROJECT.with_borrow(Clone::clone)
}
pub fn factory() -> Option<GameplayFactory> {
    PROJECT.with_borrow(|m| m.as_ref().map(|m| m.factory))
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn falx_gameplay_abi() -> u32 {
    super::ABI
}

/// # Safety
/// The loader must verify both table slots belong to one matching, live module.
/// Its module and static data must remain reachable for the lifetime of the instance.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub unsafe fn falx_gameplay_select(
    slot: usize,
    volumes: usize,
) -> std::result::Result<(), wasm_bindgen::JsValue> {
    if slot == 0 && volumes == 0 {
        set_factory(None);
        return Ok(());
    }
    if slot == 0 || volumes == 0 {
        return Err(wasm_bindgen::JsValue::from_str("missing gameplay entry"));
    }
    let create = unsafe { std::mem::transmute::<usize, GameplayFactory>(slot) };
    let describe = unsafe { std::mem::transmute::<usize, super::volume::VolumeEntry>(volumes) };
    install_project(create, describe()).map_err(|e| wasm_bindgen::JsValue::from_str(&e.0))
}
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn falx_gameplay_reserve(size: usize, align: usize) -> usize {
    let Ok(layout) = std::alloc::Layout::from_size_align(size.max(1), align) else {
        return 0;
    };
    // Global interners can hold vtables after Stop. Reclaim with the host instance.
    unsafe { std::alloc::alloc_zeroed(layout) as usize }
}

#[cfg(all(feature = "remote-gameplay", not(target_arch = "wasm32")))]
pub use native::{install, load};
#[cfg(all(feature = "remote-gameplay", not(target_arch = "wasm32")))]
mod native {
    use super::*;
    use crate::fileloader::release::{Session, digest};
    use crate::foundation::{Error, Result, ensure};
    use libloading::Library;
    use std::{collections::BTreeMap, path::Path, sync::Mutex};

    /// # Safety
    /// Only pass trusted local builds or a verified, signed release. An ABI
    /// comparison detects incompatible builds, it cannot sandbox native code.
    pub unsafe fn load(path: &Path, hash: &str) -> Result<GameplayFactory> {
        // Bevy interns system sets globally, so a stopped session can still reference
        // old code. Keep one copy per content hash, including across Stop/Play.
        static MODULES: Mutex<BTreeMap<String, (Library, GameplayFactory)>> =
            Mutex::new(BTreeMap::new());
        let mut modules = MODULES
            .lock()
            .map_err(|_| Error("gameplay loader lock failed".into()))?;
        if let Some((_, create)) = modules.get(hash) {
            return Ok(*create);
        }
        let err = |e: libloading::Error| Error(format!("cannot load gameplay: {e}"));
        let (library, create) = unsafe {
            let library = Library::new(path).map_err(err)?;
            let version = library
                .get::<unsafe extern "C" fn() -> u32>(b"falx_gameplay_abi\0")
                .map_err(err)?;
            ensure(version() == super::super::ABI, "Gameplay ABI mismatch")?;
            let check = library
                .get::<unsafe extern "C" fn() -> u64>(b"falx_gameplay_build\0")
                .map_err(err)?;
            ensure(
                check() == super::build_id(),
                "Gameplay build mismatch. Rebuild the engine and gameplay with the same toolchain and features",
            )?;
            let get = library
                .get::<unsafe extern "C" fn() -> *const ()>(b"falx_gameplay_entry\0")
                .map_err(err)?;
            let entry = get();
            ensure(!entry.is_null(), "missing gameplay factory")?;
            let create = std::mem::transmute::<*const (), GameplayFactory>(entry);
            let volumes = library
                .get::<unsafe extern "C" fn() -> *const ()>(b"falx_gameplay_volumes\0")
                .map_err(err)?();
            ensure(!volumes.is_null(), "missing gameplay volume export")?;
            let describe =
                std::mem::transmute::<*const (), super::super::volume::VolumeEntry>(volumes);
            register(create, describe())?;
            (library, create)
        };
        modules.insert(hash.into(), (library, create));
        Ok(create)
    }
    pub fn install(session: &Session) -> Result<()> {
        let o = &session.manifest.gameplay;
        let bytes = session.object(o)?;
        if bytes == crate::gameplay::EMPTY_MODULE {
            set_factory(None);
            return Ok(());
        }
        let path = session
            .path(o)
            .with_extension(std::env::consts::DLL_EXTENSION);
        let reusable = std::fs::symlink_metadata(&path).is_ok_and(|m| {
            m.is_file()
                && m.len() == o.size
                && (!cfg!(target_os = "android") || m.permissions().readonly())
        });
        if !reusable || !std::fs::read(&path).is_ok_and(|b| b == bytes) {
            crate::fileloader::release::atomic_write(&path, &bytes)?;
        }
        let path = path.canonicalize()?;
        ensure(
            digest(&std::fs::read(&path)?) == o.hash,
            "Gameplay module verification failed",
        )?;
        set_factory(Some(unsafe { load(&path, &o.hash)? }));
        Ok(())
    }
}

/// Rust type identity and layout are checked in addition to the loader version.
/// Both sides must be built from the same runtime sources and Cargo graph.
pub fn build_id() -> u64 {
    use std::{
        any::TypeId,
        hash::{DefaultHasher, Hash, Hasher},
        mem,
    };
    let mut hash = DefaultHasher::new();
    env!("FALX_RUNTIME_BUILD").hash(&mut hash);
    macro_rules! include_type {
        ($t:ty) => {
            (
                TypeId::of::<$t>(),
                mem::size_of::<$t>(),
                mem::align_of::<$t>(),
            )
                .hash(&mut hash);
        };
    }
    include_type!(super::GameplayContext<'static>);
    include_type!(super::volume::VolumeExport);
    include_type!(crate::scene::World);
    include_type!(crate::ecs::Entity);
    include_type!(crate::scene::AssetStore);
    include_type!(crate::ui::UiEvent);
    hash.finish()
}

/// The signed editor package starts with the identity of its three shared DLLs.
/// Compare before entering any project code, including DLL initialization.
#[cfg(not(target_arch = "wasm32"))]
pub fn engine_fingerprint(dir: &std::path::Path) -> std::io::Result<[u8; 32]> {
    use ring::digest::{Context, SHA256};
    let mut context = Context::new(&SHA256);
    for name in ["falx_gfx.dll", "falx_common.dll", "falx_engine.dll"] {
        let data = std::fs::read(dir.join(name))?;
        context.update(&(data.len() as u64).to_le_bytes());
        context.update(&data);
    }
    Ok(context.finish().as_ref().try_into().unwrap())
}
