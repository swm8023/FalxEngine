//! Statically linked project code for players, or a loadable native gameplay module.
// Existing project modules import Bevy types directly. They must share the host's World.
extern crate falx_runtime as bevy_ecs;

include!(env!("FALX_GAMEPLAY_GENERATED"));
const _: falx_runtime::gameplay::GameplayFactory = create;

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
mod tests {
    // A behavior compiled as a child module may still use the original crate path.
    #[derive(bevy_ecs::prelude::Component)]
    struct Counter(u32);

    #[test]
    fn project_component_and_system_run_on_the_runtime_world() {
        let mut world = falx_runtime::ecs::EcsWorld::new();
        let id = world.spawn(Counter(0)).id();
        let mut schedule = falx_runtime::ecs::Schedule::default();
        schedule.add_systems(|mut counters: bevy_ecs::prelude::Query<&mut Counter>| {
            for mut counter in &mut counters {
                counter.0 += 1;
            }
        });
        schedule.run(&mut world);
        assert_eq!(world.get::<Counter>(id).unwrap().0, 1);
    }
}
