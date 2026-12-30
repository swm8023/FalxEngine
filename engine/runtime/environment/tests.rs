use super::*;
use crate::ecs::EcsWorld;

#[test]
fn world_clock_wraps_pauses_reverses_and_seeks_independently() {
    let mut a = EcsWorld::new();
    let mut b = EcsWorld::new();
    for world in [&mut a, &mut b] {
        let (clock, weather) = EnvironmentSettings::default().build().unwrap();
        world.insert_resource(clock);
        world.insert_resource(weather);
    }
    let mut clock = a.resource_mut::<WorldClock>();
    clock.seek(23.5).unwrap();
    clock.set_speed(3600.).unwrap();
    clock.advance(49.).unwrap();
    assert_eq!(clock.hour(), 0.5);
    clock.set_paused(true);
    clock.advance(2.).unwrap();
    assert_eq!(clock.hour(), 0.5);
    clock.set_paused(false);
    clock.set_speed(-1800.).unwrap();
    clock.advance(2.).unwrap();
    assert_eq!(clock.hour(), 23.5);
    let mut weather = a.resource_mut::<WeatherState>();
    weather.transition([("rain", 1.)], 4.).unwrap();
    weather.advance(1.).unwrap();
    a.resource_mut::<WorldClock>().seek(-2.).unwrap();
    assert_eq!(a.resource::<WorldClock>().hour(), 22.);
    assert_eq!(a.resource::<WeatherState>().progress(), 0.25);
    assert_eq!(b.resource::<WeatherState>().weights().get("rain"), 0.);
    assert_eq!(b.resource::<WorldClock>().hour(), 0.);
}

#[test]
fn interrupted_weather_keeps_the_whole_vector_and_zero_seconds_is_immediate() {
    let (_, mut state) = EnvironmentSettings::default().build().unwrap();
    state.transition([("sun", 2.)], 0.).unwrap();
    assert_eq!(state.weights().get("sun"), 1.);
    state.transition([("rain", 1.)], 4.).unwrap();
    state.advance(1.).unwrap();
    let before = state.weights().clone();
    state.transition([("snow", 1.)], 2.).unwrap();
    assert_eq!(state.weights(), &before);
    state.advance(1.).unwrap();
    assert_eq!(state.weights().get("sun"), 0.375);
    assert_eq!(state.weights().get("rain"), 0.125);
    assert_eq!(state.weights().get("snow"), 0.5);
    state.advance(0.5).unwrap();
    assert_eq!(state.weights().get("sun"), 0.1875);
    assert_eq!(state.weights().get("rain"), 0.0625);
    assert_eq!(state.weights().get("snow"), 0.75);
    state.advance(100.).unwrap();
    assert_eq!(state.weights().get("snow"), 1.);
}

#[test]
fn weather_rejects_invalid_weights_and_falls_back_on_zero() {
    for bad in [-1., f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(WeatherWeights::new("sun", [("rain", bad)]).is_err());
    }
    let zero = WeatherWeights::new("sun", [("snow", 0.), ("rain", 0.)]).unwrap();
    assert_eq!(zero.get("sun"), 1.);
    let large = WeatherWeights::new("sun", [("rain", f64::MAX), ("sun", f64::MAX)]).unwrap();
    assert_eq!(large.get("rain"), 0.5);
}

#[test]
fn invalid_commands_do_not_change_an_in_flight_transition() {
    let settings = EnvironmentSettings {
        default_weather: "clear".into(),
        ..Default::default()
    };
    let bytes = serde_json::to_vec(&settings).unwrap();
    let (mut clock, mut state) = serde_json::from_slice::<EnvironmentSettings>(&bytes)
        .unwrap()
        .build()
        .unwrap();
    state.transition([("rain", 1.)], 1.).unwrap();
    assert!(clock.seek(f64::NAN).is_err());
    assert!(clock.set_speed(f64::INFINITY).is_err());
    assert!(state.transition([("snow", 1.)], -1.).is_err());
    assert!(state.transition([("snow", f64::NAN)], 0.).is_err());
    assert!(state.advance(-1.).is_err());
    state.advance(0.).unwrap();
    assert_eq!(state.progress(), 0.);
    state.advance(0.5).unwrap();
    assert_eq!(state.weights().get("clear"), 0.5);
    assert_eq!(state.weights().get("rain"), 0.5);
    assert_eq!(state.weights().iter().map(|(_, w)| w).sum::<f64>(), 1.);
    state.transition([("snow", 0.)], 0.).unwrap();
    assert_eq!(state.weights().get("clear"), 1.);
}
