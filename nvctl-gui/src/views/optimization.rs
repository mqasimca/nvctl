//! Single-device sweep and VRAM diagnostics. The worker owns all CUDA handles.
use crate::{
    message::Message,
    services::{GpuSettings, Profile, ProfileService},
    state::{AppState, GpuState, Notification, PendingAction},
    theme::{colors, font_size, spacing},
    widgets::{DataSeries, MultiSeriesGraph},
};
use iced::{
    widget::{
        button, column, container, horizontal_space, progress_bar, row, scrollable, text,
        text_input, Canvas,
    },
    Alignment, Element, Length,
};
use nvctl::{
    cli::args::{OptimizeTarget, WorkloadKind},
    commands::{
        benchmark::{self, Report, RunMode, Sample, Trial},
        diagnostics,
    },
    domain::PowerLimit,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread::JoinHandle,
    time::Instant,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Sweep(String, WorkloadKind, Vec<u32>, bool),
    Set(String, u32, u32, bool),
    Memory(String, u8),
}

impl Operation {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Sweep(..) => "Start sweep",
            Self::Set(..) => "Apply limit",
            Self::Memory(..) => "Start test",
        }
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    AllowSudo(bool),
    Path(String),
    Import,
    Recall(WorkloadKind),
    Preview(WorkloadKind),
    Test(u8),
    Select(usize, Option<OptimizeTarget>),
    Name(String),
    Save,
    SaveAll,
    Apply(bool),
    Confirmed(Operation),
    Stop,
}

fn msg(action: Action) -> Message {
    Message::Optimization(action)
}

enum Event {
    Reading(Sample),
    Status(String),
}
enum Output {
    Sweep(Report),
    Memory(diagnostics::Diagnostics),
}
#[derive(Debug)]
struct Job {
    uuid: String,
    running: Arc<AtomicBool>,
    worker: JoinHandle<Result<Output, String>>,
    events: mpsc::Receiver<Event>,
    status: String,
    kind: Option<WorkloadKind>,
}

#[derive(Debug, Default)]
struct History {
    times: VecDeque<Instant>,
    temperatures: VecDeque<f32>,
    watts: VecDeque<f32>,
    rates: VecDeque<f32>,
    missing_power: bool,
}
impl History {
    fn push(&mut self, s: Sample) {
        self.times.push_back(s.at);
        self.temperatures.push_back(s.temperature as f32);
        if let Some(w) = s.watts {
            self.watts.push_back(w);
        } else {
            self.missing_power = true;
        }
        self.rates.push_back(s.rate);
    }

    fn graph(&self, kind: WorkloadKind) -> Element<'_, Message> {
        let unit = if kind == WorkloadKind::Compute {
            " GFLOP/s"
        } else {
            " GB/s"
        };
        let series = |values: &VecDeque<f32>| values.iter().copied().fold(1.0, f32::max) * 1.1;
        let mut graph = MultiSeriesGraph::new("Trial history", &self.times)
            .add_series(DataSeries::new(
                &self.temperatures,
                "GPU",
                "°C",
                colors::ACCENT_ORANGE,
            ))
            .add_series(
                DataSeries::new(&self.rates, "Rate", unit, colors::ACCENT_CYAN)
                    .range(0., series(&self.rates)),
            );
        if !self.missing_power {
            graph = graph.add_series(
                DataSeries::new(&self.watts, "Power", " W", colors::ACCENT_GREEN)
                    .range(0., series(&self.watts)),
            );
        }
        Canvas::new(graph)
            .height(Length::Fixed(175.))
            .width(Length::Fill)
            .into()
    }
}

#[derive(Debug)]
struct Comparison {
    report: Arc<Report>,
    selected: usize,
    goal: Option<OptimizeTarget>,
    name: String,
    history: History,
    kind: WorkloadKind,
}

impl Comparison {
    fn new(report: Report, kind: WorkloadKind, history: History) -> Self {
        let mut result = Self {
            report: Arc::new(report),
            kind,
            history,
            selected: 0,
            goal: Some(OptimizeTarget::Balanced),
            name: String::new(),
        };
        result.select(result.index_for(OptimizeTarget::Balanced));
        result
    }

    fn index_for(&self, target: OptimizeTarget) -> usize {
        self.report
            .presets
            .iter()
            .find(|p| p.target == target)
            .and_then(|preset| {
                self.report
                    .trials
                    .iter()
                    .position(|t| t.limit_mw == Some(preset.limit_mw))
            })
            .unwrap_or(0)
    }
    fn select(&mut self, index: usize) {
        let Some(cap) = self.report.trials.get(index).and_then(|t| t.limit_mw) else {
            return;
        };
        self.selected = index;
        self.name = format!(
            "CUDA-{}-{}",
            if self.kind == WorkloadKind::Compute {
                "compute"
            } else {
                "memory"
            },
            if cap.is_multiple_of(1000) {
                format!("{}W", cap / 1000)
            } else {
                format!("{cap}mW")
            }
        );
    }
}

#[derive(Debug, Default)]
pub struct Optimization {
    job: Option<Job>,
    history: History,
    results: HashMap<String, Comparison>,
    memory: HashMap<String, diagnostics::Diagnostics>,
    error: Option<String>,
    pub awaiting_power: HashSet<String>,
    path: String,
    allow_sudo: bool,
}

impl Optimization {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    fn stop(&self) {
        if let Some(job) = &self.job {
            job.running.store(false, Ordering::Relaxed);
        }
    }

    fn start(
        &mut self,
        uuid: String,
        kind: Option<WorkloadKind>,
        task: impl FnOnce(&AtomicBool, mpsc::Sender<Event>) -> Result<Output, String> + Send + 'static,
    ) {
        let running = Arc::new(AtomicBool::new(true));
        let flag = running.clone();
        let (sender, events) = mpsc::channel();
        let worker = std::thread::spawn(move || task(&flag, sender));
        if kind.is_some() {
            self.results.remove(&uuid);
        } else {
            self.memory.remove(&uuid);
        }
        self.error = None;
        self.history = History::default();
        self.job = Some(Job {
            uuid,
            running,
            worker,
            events,
            status: "Starting…".into(),
            kind,
        });
    }

    pub fn poll(
        &mut self,
        gpus: &mut [GpuState],
        benchmarks: &mut super::benchmark::Benchmarks,
    ) -> bool {
        let Some(job) = self.job.as_mut() else {
            return false;
        };
        let done = job.worker.is_finished();
        for event in job.events.try_iter() {
            match event {
                Event::Reading(sample) => {
                    job.status = format!(
                        "Testing {:.1} W • {:.1} {} • {} °C",
                        sample.limit_mw.unwrap_or_default() as f64 / 1000.,
                        sample.rate,
                        if job.kind == Some(WorkloadKind::Compute) {
                            "GFLOP/s"
                        } else {
                            "GB/s"
                        },
                        sample.temperature
                    );
                    self.history.push(sample);
                }
                Event::Status(status) => job.status = status,
            }
        }
        if !done {
            return false;
        }
        let job = self.job.take().unwrap();
        let uuid = job.uuid.clone();
        let sweep = self.finish(job, gpus);
        if sweep {
            if let Some(result) = self.results.get(&uuid) {
                benchmarks.record(result.report.clone());
            }
        }
        sweep
    }

    fn finish(&mut self, job: Job, gpus: &mut [GpuState]) -> bool {
        match job
            .worker
            .join()
            .unwrap_or_else(|_| Err("Worker failed. Check the GPU power limit.".into()))
        {
            Ok(Output::Sweep(report)) => {
                if let Some(gpu) = gpus.iter_mut().find(|g| g.info.uuid == job.uuid) {
                    gpu.power_limit = PowerLimit::from_milliwatts(report.planned_limits_mw[0]);
                }
                let comparison =
                    Comparison::new(report, job.kind.unwrap(), std::mem::take(&mut self.history));
                self.results.insert(job.uuid, comparison);
            }
            Ok(Output::Memory(report)) => {
                self.memory.insert(job.uuid, report);
            }
            Err(e) => {
                self.error = Some(format!("{} • {e}", job.uuid));
                if job.kind.is_some() {
                    self.awaiting_power.insert(job.uuid);
                }
            }
        }
        job.kind.is_some()
    }

    fn shutdown(&mut self) {
        self.stop();
        if let Some(job) = self.job.take() {
            self.finish(job, &mut []);
            if let Some(error) = &self.error {
                log::warn!("Optimization stopped during shutdown: {error}");
            }
        }
    }
}

// Wait for the sweep's restoration path before normal GUI shutdown.
impl Drop for Optimization {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn update(state: &mut AppState, action: Action, profiles: &mut ProfileService) -> bool {
    if matches!(action, Action::Stop) {
        state.optimization.stop();
        return false;
    }
    if state.optimization.busy() || state.benchmarks.busy() {
        return false;
    }
    let Some(gpu) = state.current_gpu() else {
        return false;
    };
    if !gpu.cuda.available
        && matches!(
            action,
            Action::Preview(_)
                | Action::Test(_)
                | Action::Confirmed(Operation::Sweep(..) | Operation::Memory(..))
        )
    {
        state.set_notification(Notification::warning(gpu.cuda.detail.clone()));
        return false;
    }
    let uuid = gpu.info.uuid.clone();
    let current = gpu.power_limit.as_milliwatts();
    let name = gpu.info.name.clone();
    let constraints = gpu.power_constraints;
    let opt = &mut state.optimization;
    if opt.awaiting_power.contains(&uuid) {
        state.set_notification(Notification::warning(
            "Waiting for a fresh GPU power reading",
        ));
        return false;
    }
    let allow_sudo = opt.allow_sudo;
    let permission = if opt.allow_sudo {
        "If needed, use sudo -n for nvidia-smi power changes."
    } else {
        "Requires direct power-control permission."
    };
    match action {
        Action::AllowSudo(enabled) => opt.allow_sudo = enabled,
        Action::Path(path) => opt.path = path,
        Action::Import | Action::Recall(_) => {
            let result = (|| -> Result<_, String> {
                let range = constraints.ok_or("Power constraints unavailable")?;
                if let Action::Recall(kind) = action {
                    let (_, report) = state
                        .benchmarks
                        .latest(&uuid, kind)
                        .ok_or("No matching history")?;
                    let json = serde_json::to_string(report).map_err(|e| e.to_string())?;
                    return benchmark::read_sweep(&json, &uuid, range).map_err(|e| e.to_string());
                }
                let path = std::path::Path::new(opt.path.trim());
                let info = path.metadata().map_err(|e| e.to_string())?;
                if !info.is_file() || info.len() > 1024 * 1024 {
                    return Err("Choose a JSON file up to 1 MiB".into());
                }
                let json = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
                benchmark::read_sweep(&json, &uuid, range).map_err(|e| e.to_string())
            })();
            match result {
                Ok((report, kind)) => {
                    opt.results
                        .insert(uuid, Comparison::new(report, kind, History::default()));
                    opt.error = None;
                    opt.path.clear();
                }
                Err(e) => opt.error = Some(e),
            }
        }
        Action::Preview(kind) => {
            let Some(range) = constraints else {
                opt.error = Some("Power constraints unavailable".into());
                return false;
            };
            match benchmark::limits(
                current,
                range.min.as_milliwatts(),
                range.max.as_milliwatts(),
            ) {
                Ok(plan) => {
                    let caps = plan
                        .iter()
                        .map(|v| format!("{:.1}", *v as f64 / 1000.))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let description = format!("{name} ({uuid}) • {kind:?} • {caps} W. About {} seconds. Temporarily changes this GPU only and restores its starting cap. Stops at 85 °C. {permission}",plan.len()*11);
                    state.request_confirmation(
                        PendingAction::Optimization(Operation::Sweep(uuid, kind, plan, allow_sudo)),
                        "Run power sweep",
                        description,
                    );
                }
                Err(e) => opt.error = Some(e.to_string()),
            }
        }
        Action::Test(percent) => {
            let description = format!("Reserve up to {percent}% of free VRAM on {name} ({uuid}). Close memory-intensive applications first. Six patterns run for at least 10 seconds.");
            state.request_confirmation(
                PendingAction::Optimization(Operation::Memory(uuid, percent)),
                "Check video memory",
                description,
            );
        }
        Action::Select(index, goal) => {
            if let Some(c) = opt.results.get_mut(&uuid) {
                c.select(index);
                c.goal = goal;
            }
        }
        Action::Name(value) => {
            if let Some(c) = opt.results.get_mut(&uuid) {
                c.name = value;
            }
        }
        Action::SaveAll => {
            let Some(c) = opt.results.get(&uuid) else {
                return false;
            };
            let generated = c
                .report
                .presets
                .iter()
                .map(|p| {
                    Profile::new(&p.name).with_gpu_settings(
                        &uuid,
                        GpuSettings::new()
                            .with_power_limit(PowerLimit::from_milliwatts(p.limit_mw)),
                    )
                })
                .collect();
            let notice = match profiles.save_presets(generated) {
                Ok(()) => Notification::success(format!("Saved four {:?} power profiles", c.kind)),
                Err(error) => Notification::error(error.to_string()),
            };
            state.profiles = profiles.list().into_iter().cloned().collect();
            state.set_notification(notice);
        }
        Action::Save => {
            let Some(c) = opt.results.get(&uuid) else {
                return false;
            };
            let Some(cap) = c.report.trials[c.selected].limit_mw else {
                return false;
            };
            let name = c.name.trim().to_string();
            let profile = Profile::new(&name).with_gpu_settings(
                uuid,
                GpuSettings::new().with_power_limit(PowerLimit::from_milliwatts(cap)),
            );
            match profiles.save(profile) {
                Ok(()) => {
                    state.profiles = profiles.list().into_iter().cloned().collect();
                    state.set_notification(Notification::success(format!("Saved profile {name}")));
                }
                Err(e) => state.set_notification(Notification::error(e.to_string())),
            }
        }
        Action::Apply(restore) => {
            let Some(c) = opt.results.get(&uuid) else {
                return false;
            };
            let index = if restore { 0 } else { c.selected };
            let Some(cap) = c.report.trials[index].limit_mw else {
                return false;
            };
            let description = format!("{name} ({uuid}) • {:.1} W to {:.1} W. This setting stays active after you close the window. Other GPUs are unchanged. {permission}",current as f64/1000.,cap as f64/1000.);
            state.request_confirmation(
                PendingAction::Optimization(Operation::Set(uuid, current, cap, allow_sudo)),
                "Change power limit",
                description,
            );
        }
        Action::Confirmed(operation) => match operation {
            Operation::Sweep(id, kind, plan, allow_sudo) if id == uuid => {
                opt.start(uuid, Some(kind), move |flag, tx| {
                    benchmark::execute_with_progress(
                        id,
                        10.try_into().unwrap(),
                        Some(kind),
                        Some(OptimizeTarget::Balanced),
                        flag,
                        RunMode::Confirmed {
                            plan: &plan,
                            allow_sudo,
                        },
                        |s| {
                            let _ = tx.send(Event::Reading(s));
                        },
                    )
                    .map(Output::Sweep)
                    .map_err(|e| e.to_string())
                });
            }
            Operation::Memory(id, percent) if id == uuid => {
                opt.start(uuid, None, move |flag, tx| {
                    diagnostics::test_memory(
                        id,
                        percent,
                        10.try_into().unwrap(),
                        flag,
                        false,
                        |s| {
                            let _ = tx.send(Event::Status(s));
                        },
                    )
                    .map(Output::Memory)
                    .map_err(|e| e.to_string())
                });
            }
            Operation::Set(id, expected, cap, allow_sudo) if id == uuid => {
                match benchmark::apply_cap(&id, expected, cap, allow_sudo) {
                    Ok(()) => {
                        state.current_gpu_mut().unwrap().power_limit =
                            PowerLimit::from_milliwatts(cap);
                        state.set_gpu_pending_power(&id, None);
                        state.set_notification(Notification::success(format!(
                            "Applied {:.1} W",
                            cap as f64 / 1000.
                        )));
                    }
                    Err(e) => {
                        opt.awaiting_power.insert(id);
                        state.set_notification(Notification::error(e.to_string()));
                    }
                }
                return true;
            }
            _ => opt.error = Some("GPU selection changed. Review the action again.".into()),
        },
        Action::Stop => {}
    }
    false
}

fn comparison(c: &Comparison, current: u32) -> Element<'_, Message> {
    let rows = &c.report.trials;
    let baseline = &rows[0];
    let selected = &rows[c.selected];
    let max = rows
        .iter()
        .filter_map(|t| t.rate_per_watt)
        .fold(0., f64::max);
    let mut presets = row![].spacing(spacing::SM);
    for preset in &c.report.presets {
        let index = c.index_for(preset.target);
        let watts = rows[index].limit_mw.unwrap_or_default() as f64 / 1000.;
        presets = presets.push(
            button(column![
                text(format!("{:?}", preset.target)).size(font_size::SM),
                text(format!("{watts:.1} W")).size(font_size::LG)
            ])
            .width(Length::FillPortion(1))
            .style(if c.goal == Some(preset.target) {
                button::primary
            } else {
                super::power_control::secondary_button_style
            })
            .on_press(msg(Action::Select(index, Some(preset.target)))),
        );
    }
    let watts = |t: &Trial| t.average_watts().unwrap_or_default();
    let rate = |t: &Trial| 100. * t.rate / baseline.rate;
    let efficiency = |t: &Trial| t.rate_per_watt.unwrap_or_default();
    let delta = 100. * (efficiency(selected) / efficiency(baseline) - 1.);
    let mut panel = column![
        text(format!("{:?} results", c.kind)).size(font_size::XL),
        presets,
        text(format!(
            "{:.1}% throughput retained    •    {:+.1}% efficiency    •    {:.1} to {:.1} W average",
            rate(selected),
            delta,
            watts(baseline),
            watts(selected)
        ))
        .color(colors::ACCENT_GREEN),
        row![
            text("Cap").width(85),
            text(format!("Efficiency ({}/W)",baseline.unit)).width(Length::Fill),
            text("Rate").width(150),
            text("Retained").width(70),
            text("Peak").width(54),
        ].spacing(spacing::SM).padding([0,10])
    ]
    .spacing(spacing::SM);
    for (i, t) in rows.iter().enumerate() {
        let line = row![
            text(format!(
                "{:.1} W",
                t.limit_mw.unwrap_or_default() as f64 / 1000.
            ))
            .width(85),
            progress_bar(0.0..=max as f32, efficiency(t) as f32)
                .height(8)
                .style(|_| progress_bar::Style {
                    background: colors::BG_OVERLAY.into(),
                    bar: colors::ACCENT_CYAN.into(),
                    border: iced::Border::default().rounded(3)
                }),
            text(format!("{:.2}", efficiency(t))).width(74),
            text(format!("{:.1} {}", t.rate, t.unit)).width(150),
            text(format!("{:.1}%", rate(t))).width(70),
            text(format!("{} °C", t.peak_c)).width(54),
        ]
        .spacing(spacing::SM)
        .align_y(Alignment::Center);
        panel = panel.push(
            button(line)
                .width(Length::Fill)
                .style(if i == c.selected {
                    super::power_control::secondary_button_style
                } else {
                    button::text
                })
                .on_press(msg(Action::Select(i, None))),
        );
    }
    panel = panel.push(
        row![
            text_input("Profile name", &c.name).on_input(|v| msg(Action::Name(v))),
            button("Save").on_press_maybe((!c.name.trim().is_empty()).then_some(msg(Action::Save))),
            button("Apply").on_press_maybe(
                (selected.limit_mw != Some(current)).then_some(msg(Action::Apply(false)))
            ),
            button("Restore baseline")
                .style(super::power_control::secondary_button_style)
                .on_press_maybe(
                    (baseline.limit_mw != Some(current)).then_some(msg(Action::Apply(true)))
                )
        ]
        .spacing(spacing::SM)
        .align_y(Alignment::Center),
    );
    let balanced = rows[c.index_for(OptimizeTarget::Balanced)]
        .limit_mw
        .unwrap_or_default();
    panel = panel.push(row![
        text(format!("Recommended for {:?} • Balanced {:.1} W", c.kind, balanced as f64 / 1000.)).width(Length::Fill),
        button("Save all four profiles").on_press(msg(Action::SaveAll))
    ].align_y(Alignment::Center)).push(text("Quiet uses the fewest watts at 90% throughput or higher. Performance and Balanced keep at least 95% and 90%. Efficiency has no floor.").size(font_size::SM).color(colors::TEXT_SECONDARY));
    if c.history.times.is_empty() {
        panel = panel.push(
            text("Saved sweep • Restore baseline uses the first measured cap.").size(font_size::SM),
        );
    } else {
        panel = panel.push(c.history.graph(c.kind));
    }
    panel.into()
}

pub fn view(state: &AppState) -> Element<'_, Message> {
    let opt = &state.optimization;
    let mut body = column![text("Optimization").size(font_size::XXL)]
        .padding(spacing::LG)
        .spacing(spacing::MD)
        .width(Length::Fill);
    if let Some(job) = &opt.job {
        body = body
            .push(
                row![
                    text(&job.uuid),
                    horizontal_space(),
                    button("Stop")
                        .style(button::danger)
                        .on_press(msg(Action::Stop))
                ]
                .align_y(Alignment::Center),
            )
            .push(
                text(if job.running.load(Ordering::Relaxed) {
                    job.status.as_str()
                } else {
                    "Stopping and releasing resources…"
                })
                .color(colors::ACCENT_CYAN),
            );
        if let Some(kind) = job.kind {
            body = body.push(opt.history.graph(kind));
        } else if let Some(gpu) = state.gpus.iter().find(|g| g.info.uuid == job.uuid) {
            body = body.push(super::dashboard::view_temp_history(gpu));
        }
    } else if let Some(gpu) = state.current_gpu() {
        let uuid = &gpu.info.uuid;
        if !opt.awaiting_power.contains(uuid) {
            body = body.push(
                text(format!(
                    "{}   •   {:.1} W current limit   •   {} °C",
                    gpu.info.name,
                    gpu.power_limit.as_watts_f64(),
                    gpu.temperature.as_celsius()
                ))
                .color(colors::TEXT_SECONDARY),
            );
        }
        body = body.push(
            text(&gpu.cuda.detail)
                .size(font_size::SM)
                .color(if gpu.cuda.available {
                    colors::ACCENT_GREEN
                } else {
                    colors::ACCENT_ORANGE
                }),
        );
        if let Some(err) = &opt.error {
            body = body.push(text(err).color(colors::ACCENT_ORANGE));
        }
        if opt.awaiting_power.contains(uuid) {
            body = body.push(text(
                "Waiting for a fresh power reading. Check the GPU limit before continuing.",
            ));
        } else if state.benchmarks.busy() {
            body = body.push(text(
                "Wait for the active benchmark or stop it in Benchmark.",
            ));
        } else {
            let compute = button("Optimize compute").on_press_maybe(
                gpu.cuda
                    .available
                    .then_some(msg(Action::Preview(WorkloadKind::Compute))),
            );
            let memory = button("Optimize memory")
                .style(super::power_control::secondary_button_style)
                .on_press_maybe(
                    gpu.cuda
                        .available
                        .then_some(msg(Action::Preview(WorkloadKind::Memory))),
                );
            body = body.push(row![compute,memory].spacing(spacing::SM))
                .push(text("Review up to five power limits before starting. Each trial lasts 10 seconds after warmup.").size(font_size::SM));
            body = body.push(
                iced::widget::checkbox(
                    "Allow sudo -n for nvidia-smi power changes when NVML denies access",
                    opt.allow_sudo,
                )
                .on_toggle(|v| msg(Action::AllowSudo(v)))
                .size(16)
                .text_size(font_size::BASE),
            );
            if let Some(error) = &state.benchmarks.storage_error {
                body = body.push(text(error).color(colors::ACCENT_ORANGE));
            }
            let mut recent = row![].spacing(spacing::SM);
            let mut has_history = false;
            for kind in [WorkloadKind::Compute, WorkloadKind::Memory] {
                if let Some((at, _)) = state.benchmarks.latest(uuid, kind) {
                    has_history = true;
                    recent = recent.push(
                        button(
                            text(format!("Open last {kind:?} sweep • {at}")).size(font_size::SM),
                        )
                        .style(button::text)
                        .on_press(msg(Action::Recall(kind))),
                    );
                }
            }
            if has_history {
                body = body.push(recent);
            }
            if let Some(c) = opt.results.get(uuid) {
                body = body.push(
                    container(comparison(c, gpu.power_limit.as_milliwatts()))
                        .padding(spacing::MD)
                        .width(Length::Fill)
                        .style(|_| container::Style {
                            background: Some(colors::BG_SURFACE.into()),
                            border: iced::Border::default().rounded(10),
                            ..Default::default()
                        }),
                );
            } else {
                body = body.push(super::dashboard::view_temp_history(gpu));
            }
            body = body.push(
                row![
                    text_input("Path to an nvctl optimize JSON report", &opt.path)
                        .on_input(|s| msg(Action::Path(s)))
                        .on_submit(msg(Action::Import)),
                    button("Import sweep")
                        .style(super::power_control::secondary_button_style)
                        .on_press_maybe(
                            (!opt.path.trim().is_empty()).then_some(msg(Action::Import))
                        )
                ]
                .spacing(spacing::SM)
                .align_y(Alignment::Center),
            );
            body = body
                .push(text("VRAM diagnostics").size(font_size::XL))
                .push(
                    text(format!(
                        "{} MiB free   •   Six patterns   •   512 MiB minimum reserve",
                        gpu.memory_info.free >> 20
                    ))
                    .size(font_size::SM),
                )
                .push(
                    row![
                        button("Test 25% of free VRAM")
                            .on_press_maybe(gpu.cuda.available.then_some(msg(Action::Test(25)))),
                        button("Test 75%")
                            .style(super::power_control::secondary_button_style)
                            .on_press_maybe(gpu.cuda.available.then_some(msg(Action::Test(75))))
                    ]
                    .spacing(spacing::SM),
                );
            if let Some(report) = opt.memory.get(uuid) {
                body = body.push(text(report.summary()).color(colors::ACCENT_GREEN));
            }
        }
    } else {
        body = body.push(text("No GPU selected"));
    }
    scrollable(body).height(Length::Fill).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_retest_removes_previous_memory_success() {
        let mut opt = Optimization::default();
        opt.start("GPU-A".into(), None, |_, _| {
            Ok(Output::Memory(diagnostics::Diagnostics {
                gpu_uuid: "GPU-A".into(),
                free_mib: 4096,
                planned_mib: 1024,
                verified_mib: 1024,
                completed_passes: 1,
                patterns: vec!["ones"],
                peak_c: 65,
                elapsed_seconds: 10.,
                dry_run: false,
            }))
        });
        let job = opt.job.take().unwrap();
        opt.finish(job, &mut []);
        assert!(opt.memory.contains_key("GPU-A"));
        opt.start("GPU-A".into(), None, |_, _| Err("mismatch".into()));
        let job = opt.job.take().unwrap();
        opt.finish(job, &mut []);
        assert!(!opt.memory.contains_key("GPU-A"));
        assert!(opt.error.as_deref().unwrap().contains("mismatch"));
        assert!(opt.awaiting_power.is_empty());
    }

    #[test]
    fn sweep_restores_cached_limit_and_shutdown_keeps_failure_details() {
        use nvctl::domain::{GpuInfo, PowerConstraints};
        let mut opt = Optimization::default();
        let mut gpu = GpuState::new(GpuInfo::new(0, "test".into(), "GPU-A".into()));
        gpu.power_limit = PowerLimit::from_watts(200);
        let range = PowerConstraints::new(
            PowerLimit::from_watts(100),
            PowerLimit::from_watts(300),
            PowerLimit::from_watts(250),
        );
        let (report, kind) = benchmark::read_sweep(r#"{
            "gpu_uuid":"GPU-A","planned_limits_mw":[250500,200000],
            "dry_run":false,"seconds_per_trial":10,"trials":[
              {"gpu_uuid":"GPU-A","elapsed_seconds":10,"average_power_watts":250,"throttle_seconds":{},
               "limit_mw":250500,"peak_c":60,"final_c":59,"passes":10,"rate":100,"unit":"GB/s"},
              {"gpu_uuid":"GPU-A","elapsed_seconds":10,"average_power_watts":200,"throttle_seconds":{},
               "limit_mw":200000,"peak_c":60,"final_c":59,"passes":10,"rate":80,"unit":"GB/s"}
            ]}"#, "GPU-A", range).unwrap();
        opt.start("GPU-A".into(), Some(kind), move |_, _| {
            Ok(Output::Sweep(report))
        });
        let job = opt.job.take().unwrap();
        assert!(opt.finish(job, std::slice::from_mut(&mut gpu)));
        assert_eq!(gpu.power_limit.as_milliwatts(), 250500);
        assert_eq!(opt.results["GPU-A"].name, "CUDA-memory-250500mW");
        opt.start("GPU-A".into(), Some(kind), |_, _| {
            Err("Failed to restore 250500 mW".into())
        });
        opt.shutdown();
        assert!(!opt.results.contains_key("GPU-A"));
        assert!(opt.awaiting_power.contains("GPU-A"));
        assert_eq!(
            opt.error.as_deref(),
            Some("GPU-A • Failed to restore 250500 mW")
        );
    }

    #[test]
    fn dropping_window_waits_for_cancelled_worker() {
        let done = Arc::new(AtomicBool::new(false));
        let copy = done.clone();
        let mut opt = Optimization::default();
        opt.start("GPU-A".into(), None, move |running, _| {
            while running.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
            copy.store(true, Ordering::SeqCst);
            Err("cancelled".into())
        });
        drop(opt);
        assert!(done.load(Ordering::SeqCst));
    }
}
