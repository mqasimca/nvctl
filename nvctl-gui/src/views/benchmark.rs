use crate::{
    message::Message,
    state::AppState,
    theme::{colors, font_size, spacing},
};
use iced::{
    widget::{button, column, row, scrollable, text},
    Element, Task,
};
use nvctl::{
    cli::args::WorkloadKind,
    commands::benchmark::{execute, Report},
};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Run {
    at: String,
    report: Arc<Report>,
}

const KEEP: usize = 20;

#[derive(Debug, Default)]
pub struct Benchmarks {
    active: Option<(String, Arc<AtomicBool>)>,
    error: Option<String>,
    history: Vec<Run>,
    path: Option<PathBuf>,
    pub storage_error: Option<String>,
}

impl Benchmarks {
    pub fn open() -> Self {
        match directories::ProjectDirs::from("", "", "nvctl") {
            Some(dirs) => Self::load(dirs.data_local_dir().join("benchmarks.json")),
            None => {
                let mut bench = Self::default();
                bench.storage_error = Some("No data directory. History is session-only.".into());
                bench
            }
        }
    }

    fn load(path: PathBuf) -> Self {
        let mut bench = Self::default();
        let read = || -> Result<Vec<Run>, String> {
            let file = match std::fs::File::open(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                result => result.map_err(|e| e.to_string())?,
            };
            if file.metadata().map_err(|e| e.to_string())?.len() > 2 * 1024 * 1024 {
                return Err("history exceeds 2 MiB".into());
            }
            let mut runs: Vec<Run> = serde_json::from_reader(file).map_err(|e| e.to_string())?;
            runs.truncate(KEEP);
            Ok(runs)
        };
        match read() {
            Ok(runs) => {
                bench.history = runs;
                bench.path = Some(path);
            }
            Err(error) => {
                bench.storage_error = Some(format!(
                    "Cannot load {} ({error}). Keeping new runs in memory.",
                    path.display()
                ))
            }
        }
        bench
    }

    pub fn record(&mut self, report: Arc<Report>) {
        self.history.insert(
            0,
            Run {
                at: chrono::Utc::now().format("%Y-%m-%d %H:%M UTC").to_string(),
                report,
            },
        );
        self.history.truncate(KEEP);
        let Some(path) = &self.path else { return };
        let save = || -> std::io::Result<()> {
            let dir = path.parent().unwrap();
            std::fs::create_dir_all(dir)?;
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(file.as_file_mut(), &self.history)?;
            file.persist(path)?;
            Ok(())
        };
        self.storage_error = save()
            .err()
            .map(|e| format!("Cannot save benchmark history: {e}"));
    }

    pub fn latest(&self, uuid: &str, kind: WorkloadKind) -> Option<(&str, &Report)> {
        let unit = if kind == WorkloadKind::Compute {
            "GFLOP/s"
        } else {
            "GB/s"
        };
        self.history
            .iter()
            .find(|r| {
                r.report.gpu_uuid == uuid
                    && r.report.trials.len() > 1
                    && r.report.trials[0].unit == unit
            })
            .map(|r| (r.at.as_str(), r.report.as_ref()))
    }

    pub fn busy(&self) -> bool {
        self.active.is_some()
    }

    pub fn start(&mut self, uuid: String, kind: WorkloadKind) -> Task<Message> {
        if self.active.is_some() {
            return Task::none();
        }
        let flag = Arc::new(AtomicBool::new(true));
        self.active = Some((uuid.clone(), flag.clone()));
        self.error = None;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    execute(uuid, 10.try_into().unwrap(), Some(kind), None, &flag, false)
                        .map(Arc::new)
                        .map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| e.to_string())?
            },
            Message::BenchmarkDone,
        )
    }
    pub fn stop(&self) {
        if let Some((_, flag)) = &self.active {
            flag.store(false, Ordering::Relaxed);
        }
    }
    pub fn finish(&mut self, result: Result<Arc<Report>, String>) {
        self.active = None;
        match result {
            Ok(report) => self.record(report),
            Err(error) => self.error = Some(error),
        }
    }
}

impl Drop for Benchmarks {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn view(state: &AppState) -> Element<'_, Message> {
    let bench = &state.benchmarks;
    let mut body = column![text("CUDA benchmark").size(font_size::XXL)]
        .spacing(spacing::MD)
        .padding(spacing::LG);
    if let Some((uuid, _)) = &bench.active {
        body = body.push(
            row![
                text(format!("Running on {uuid}")),
                button("Stop").on_press(Message::BenchmarkStop)
            ]
            .spacing(spacing::MD),
        );
    }
    if let Some(error) = &bench.storage_error {
        body = body.push(text(error).color(colors::ACCENT_ORANGE));
    }
    if let Some(error) = &bench.error {
        body = body.push(text(error).color(colors::ACCENT_ORANGE));
    }
    if let Some(gpu) = state.current_gpu() {
        body = body
            .push(text(format!(
                "{}  •  {:.1} W cap",
                gpu.info.name,
                gpu.power_limit.as_watts_f64()
            )))
            .push(
                text("Runs on this GPU only for 10 seconds after warmup. Stops at 85 °C.")
                    .color(colors::TEXT_SECONDARY),
            );
        body = body.push(
            text(&gpu.cuda.detail)
                .size(font_size::SM)
                .color(if gpu.cuda.available {
                    colors::ACCENT_GREEN
                } else {
                    colors::ACCENT_ORANGE
                }),
        );
        if state.optimization.busy() {
            body = body.push(text("A test is running in Optimization."));
        } else if bench.active.is_none() {
            body = body.push(
                row![
                    button("Run compute").on_press_maybe(
                        gpu.cuda
                            .available
                            .then_some(Message::BenchmarkStart(WorkloadKind::Compute))
                    ),
                    button("Run memory").on_press_maybe(
                        gpu.cuda
                            .available
                            .then_some(Message::BenchmarkStart(WorkloadKind::Memory))
                    )
                ]
                .spacing(spacing::MD),
            );
        }
        body = body
            .push(super::dashboard::view_temp_history(gpu))
            .push(text("Benchmark history").size(font_size::LG))
            .push(
                text("Change the cap in Power and repeat the same test to compare efficiency.")
                    .color(colors::TEXT_SECONDARY),
            );
        let runs: Vec<_> = bench
            .history
            .iter()
            .filter(|r| r.report.gpu_uuid == gpu.info.uuid)
            .collect();
        for run in &runs {
            let kind = if run.report.trials.len() > 1 {
                "Power sweep"
            } else {
                "Benchmark"
            };
            body = body.push(
                text(format!("{}  •  {kind}", run.at))
                    .size(font_size::SM)
                    .color(colors::TEXT_SECONDARY),
            );
            for trial in &run.report.trials {
                let best = trial.rate_per_watt.is_some()
                    && runs
                        .iter()
                        .flat_map(|r| &r.report.trials)
                        .filter(|t| t.unit == trial.unit)
                        .all(|t| t.rate_per_watt <= trial.rate_per_watt);
                body = body.push(text(trial.summary()).color(if best {
                    colors::ACCENT_GREEN
                } else {
                    colors::TEXT_PRIMARY
                }));
            }
        }
        if !runs.is_empty() {
            body = body.push(
                text("Green marks the best throughput per watt for each test.").size(font_size::SM),
            );
        }
    } else {
        body = body.push(text("No GPU selected"));
    }
    scrollable(body).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Arc<Report> {
        Arc::new(serde_json::from_str(r#"{
            "gpu_uuid":"GPU-A","planned_limits_mw":[300000,200000],
            "dry_run":false,"seconds_per_trial":10,"trials":[
              {"gpu_uuid":"GPU-A","elapsed_seconds":10,"average_power_watts":250,"throttle_seconds":{},
               "limit_mw":300000,"peak_c":60,"final_c":59,"passes":10,"rate":100,"unit":"GB/s"},
              {"gpu_uuid":"GPU-A","elapsed_seconds":10,"average_power_watts":200,"throttle_seconds":{},
               "limit_mw":200000,"peak_c":60,"final_c":59,"passes":10,"rate":94,"unit":"GB/s"}
            ]}"#).unwrap())
    }

    #[test]
    fn persisted_history_is_bounded_and_scoped_by_device_and_workload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("benchmarks.json");
        let mut bench = Benchmarks::load(path.clone());
        for _ in 0..=KEEP {
            bench.finish(Ok(sample()));
        }
        bench.finish(Err("cancelled".into()));
        let loaded = Benchmarks::load(path);
        assert_eq!(loaded.history.len(), KEEP);
        assert!(loaded.latest("GPU-A", WorkloadKind::Compute).is_none());
        assert!(loaded.latest("GPU-B", WorkloadKind::Memory).is_none());
        let (_, report) = loaded.latest("GPU-A", WorkloadKind::Memory).unwrap();
        assert_eq!(report.trials[1].rate, 94.);
    }

    #[test]
    fn invalid_history_is_preserved_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("benchmarks.json");
        std::fs::write(&path, "bad json").unwrap();
        let mut bench = Benchmarks::load(path.clone());
        bench.finish(Ok(sample()));
        assert_eq!(bench.history.len(), 1);
        assert!(bench.storage_error.is_some());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "bad json");
    }
}
