use falx_runtime::foundation::log as falx_log;
use std::sync::Mutex;

struct CapturedLog {
    level: log::Level,
    target: String,
    message: String,
    module: Option<String>,
}

struct Recorder(Mutex<Vec<CapturedLog>>);

impl log::Log for Recorder {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        self.0.lock().unwrap().push(CapturedLog {
            level: record.level(),
            target: record.target().to_owned(),
            message: record.args().to_string(),
            module: record.module_path().map(str::to_owned),
        });
    }

    fn flush(&self) {}
}

static RECORDER: Recorder = Recorder(Mutex::new(Vec::new()));

#[test]
fn foundation_macros_respect_the_host_logger() {
    log::set_logger(&RECORDER).unwrap();
    log::set_max_level(log::LevelFilter::Info);

    let config = falx_log::Config {
        engine_level: falx_log::LevelFilter::Trace,
        dependency_level: falx_log::LevelFilter::Off,
    };
    falx_log::init(config);
    falx_log::init(config);

    assert!(falx_log::enabled!(target: "falx::test", falx_log::Level::Info));
    falx_log::info!(target: "falx::test", "adapter={}", "Mock GPU");
    falx_log::debug!("{}", must_not_be_evaluated());

    let records = RECORDER.0.lock().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].level, log::Level::Info);
    assert_eq!(records[0].target, "falx::test");
    assert_eq!(records[0].message, "adapter=Mock GPU");
    assert_eq!(records[0].module.as_deref(), Some(module_path!()));
}

fn must_not_be_evaluated() -> &'static str {
    panic!("disabled log arguments must not be evaluated")
}
