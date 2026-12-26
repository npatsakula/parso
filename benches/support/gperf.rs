//! The gperftools hook behind `--profile-time`, shared by the benches of
//! parso, parso-json and parso-xml. It is built only under `--cfg gperf`
//! (`RUSTFLAGS="--cfg gperf"`, gperftools' `libprofiler` on the library
//! path); a plain `cargo bench` links nothing more. Criterion 0.5 dropped
//! its cpuprofiler feature, so the trait is implemented here.

use criterion::Criterion;

/// Criterion's defaults, with the profiler under `--cfg gperf`.
pub fn config() -> Criterion {
    let criterion = Criterion::default();
    #[cfg(gperf)]
    let criterion = criterion.with_profiler(Gperf);
    criterion
}

#[cfg(gperf)]
struct Gperf;

#[cfg(gperf)]
impl criterion::profiler::Profiler for Gperf {
    fn start_profiling(&mut self, benchmark_id: &str, _dir: &std::path::Path) {
        let name = benchmark_id.replace(['/', '\\', ' '], "_");
        cpuprofiler::PROFILER.lock().unwrap().start(format!("{name}.pb")).expect("profiler start");
    }

    fn stop_profiling(&mut self, _benchmark_id: &str, _dir: &std::path::Path) {
        cpuprofiler::PROFILER.lock().unwrap().stop().expect("profiler stop");
    }
}
