//! Statically linked project code for players, or a loadable native gameplay module.

include!(env!("FALX_GAMEPLAY_GENERATED"));
const _: falx_runtime::gameplay::GameplayFactory = create;

#[cfg(not(falx_project_volumes))]
pub fn volume_export() -> falx_runtime::gameplay::volume::VolumeExport {
    Default::default()
}

/// Statically linked players validate exactly the same export as loadable modules.
pub fn install() -> falx_runtime::foundation::Result<()> {
    falx_runtime::gameplay::bridge::install_project(create, volume_export())
}

#[cfg(feature = "module")]
#[unsafe(no_mangle)]
pub extern "C" fn falx_gameplay_volumes() -> *const () {
    volume_export as falx_runtime::gameplay::volume::VolumeEntry as *const ()
}

#[cfg(feature = "module")]
#[unsafe(no_mangle)]
pub extern "C" fn falx_gameplay_abi() -> u32 {
    falx_runtime::gameplay::ABI
}

#[cfg(feature = "module")]
#[unsafe(no_mangle)]
pub extern "C" fn falx_gameplay_entry() -> *const () {
    create as falx_runtime::gameplay::GameplayFactory as *const ()
}

#[cfg(feature = "module")]
#[unsafe(no_mangle)]
pub extern "C" fn falx_gameplay_build() -> u64 {
    falx_runtime::gameplay::bridge::build_id()
}

#[cfg(all(windows, feature = "shared-runtime"))]
extern crate falx_engine;

#[cfg(test)]
mod volume_tests;

#[cfg(test)]
mod tests {
    use falx_runtime::ecs::{Component, EcsWorld, Query, Schedule};

    #[derive(Component)]
    struct Counter(u32);

    #[test]
    fn project_component_and_system_run_on_the_runtime_world() {
        let mut world = EcsWorld::new();
        let id = world.spawn(Counter(0)).id();
        let mut schedule = Schedule::default();
        schedule.add_systems(|mut counters: Query<&mut Counter>| {
            for mut counter in &mut counters {
                counter.0 += 1;
            }
        });
        schedule.run(&mut world);
        assert_eq!(world.get::<Counter>(id).unwrap().0, 1);
    }
}
