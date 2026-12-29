//! CUDA provides repeatable work. NVML owns measurements and temporary power caps.
use super::{
    measure::{Counters, Measurement},
    runtime::install_shutdown_handler,
    selection::{select_gpu_uuids, GpuSelector},
};
use crate::{
    cli::args::{OptimizeTarget, OutputFormat, WorkloadKind},
    nvml::{NvmlDevice, NvmlManager},
    services::mutation_lock::GpuMutationGuard,
    AppError, Result,
};
use nvctl_cuda::Workload;
use nvml_wrapper::{enum_wrappers::device::TemperatureSensor, Device};
use serde::Serialize;
use std::{
    num::NonZeroU32,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub(super) fn failure(e: impl std::fmt::Display) -> AppError {
    AppError::Workload(e.to_string())
}

#[derive(Debug, Serialize, serde::Deserialize)]
pub struct Trial {
    #[serde(flatten)]
    measurement: Measurement,
    pub limit_mw: Option<u32>,
    pub peak_c: u32,
    pub final_c: u32,
    pub passes: u64,
    pub rate: f64,
    pub unit: String,
    pub rate_per_watt: Option<f64>,
}

#[derive(Debug, Serialize, serde::Deserialize)]
pub struct Report {
    pub gpu_uuid: String,
    pub planned_limits_mw: Vec<u32>,
    pub trials: Vec<Trial>,
    pub recommended_mw: Option<u32>,
    pub dry_run: bool,
    pub seconds_per_trial: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_profile_toml: Option<String>,
    // Never trust profile data from an imported report.
    #[serde(skip_deserializing, skip_serializing_if = "Vec::is_empty")]
    pub presets: Vec<Preset>,
}

#[derive(Debug, Serialize)]
pub struct Preset {
    pub target: OptimizeTarget,
    pub limit_mw: u32,
    pub name: String,
    pub profile_toml: String,
}

impl Report {
    fn generate_presets(&mut self, kind: WorkloadKind) -> Result<()> {
        use OptimizeTarget::*;
        let workload = if kind == WorkloadKind::Compute {
            "compute"
        } else {
            "memory"
        };
        let id: String = self
            .gpu_uuid
            .trim_start_matches("GPU-")
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(8)
            .collect();
        for target in [Quiet, Performance, Balanced, Efficiency] {
            let cap = recommend(&self.trials, target)
                .ok_or_else(|| failure("No qualifying power trial"))?;
            let name = format!("CUDA-{workload}-{target:?}-{id}");
            self.presets.push(Preset {
                target,
                limit_mw: cap,
                profile_toml: named_profile(&self.gpu_uuid, cap, &name)?,
                name,
            });
        }
        Ok(())
    }
}

pub(super) fn check(device: &Device<'_>, running: &AtomicBool) -> Result<u32> {
    if !running.load(Ordering::Relaxed) {
        return Err(failure("Workload cancelled"));
    }
    let temp = device
        .temperature(TemperatureSensor::Gpu)
        .map_err(NvmlDevice::convert_error)?;
    if temp >= 85 {
        return Err(failure(format!("Stopped at {temp} °C (85 °C cutoff)")));
    }
    Ok(temp)
}

/// Throughput and temperature for the most recent sampling interval.
#[derive(Clone, Debug)]
pub struct Sample {
    pub at: Instant,
    pub limit_mw: Option<u32>,
    pub temperature: u32,
    pub watts: Option<f32>,
    pub rate: f32,
}

struct TrialSettings<'a> {
    limit_mw: Option<u32>,
    fans: Option<(&'a NvmlDevice<'a>, u32, u8)>,
}

fn verify_fan(index: u32, target: u8, manual: bool, speed: u32) -> Result<()> {
    if !manual || speed != u32::from(target) {
        return Err(failure(format!("Fan {index} expected manual {target}%, read {speed}% (manual={manual}). Stopping calibration.")));
    }
    Ok(())
}

// Read the exact command separately from the speed, which can lag on
// spin-up and fluctuate slightly even when the setpoint is unchanged.
fn spinning_fast_enough(speed: u8, target: u8) -> bool {
    u16::from(speed) * 10 >= u16::from(target) * 9
}

fn fans_ready(device: &NvmlDevice<'_>, count: u32, target: u8, settling: bool) -> Result<bool> {
    use crate::{domain::FanPolicy, nvml::GpuDevice};
    let mut ready = true;
    for index in 0..count {
        let manual = device.fan_policy(index)? == FanPolicy::Manual;
        verify_fan(index, target, manual, device.fan_target(index)?)?;
        let speed = device.fan_speed(index)?.as_percentage();
        if !spinning_fast_enough(speed, target) {
            if !settling {
                return Err(failure(format!(
                    "Fan {index} speed {speed}% below 90% of the {target}% target"
                )));
            }
            ready = false;
        }
    }
    Ok(ready)
}

fn trial(
    device: &Device<'_>,
    work: &mut Workload,
    kind: Option<WorkloadKind>,
    duration: Duration,
    running: &AtomicBool,
    settings: TrialSettings<'_>,
    progress: &mut dyn FnMut(Sample),
) -> Result<Trial> {
    let TrialSettings { limit_mw, fans } = settings;
    let check_trial = || -> Result<u32> {
        let temp = check(device, running)?;
        if let Some((monitor, count, target)) = fans {
            fans_ready(monitor, count, target, false)?;
        }
        Ok(temp)
    };
    let mut peak_c = check_trial()?;
    let warmup = Instant::now();
    let mut sampled = warmup;
    while warmup.elapsed() < Duration::from_secs(1) {
        work.step().map_err(failure)?;
        if sampled.elapsed() >= Duration::from_millis(50) {
            peak_c = peak_c.max(check_trial()?);
            sampled = Instant::now();
        }
    }
    peak_c = peak_c.max(check_trial()?);
    let uuid = device.uuid().map_err(NvmlDevice::convert_error)?;
    let start = Counters::read(device)?;
    let clock = Instant::now();
    let mut passes = 0;
    let mut last = (clock, 0);
    let scale = if kind.is_some() {
        work.units() as f64 / 1e9
    } else {
        1.0
    };
    let mut sampled = clock;
    while clock.elapsed() < duration {
        if kind.is_none() {
            work.verify_pattern(if passes % 2 == 0 { 0 } else { u32::MAX })
                .map_err(failure)?;
        } else {
            work.step().map_err(failure)?;
        }
        passes += 1;
        if sampled.elapsed() >= Duration::from_millis(50) || !running.load(Ordering::Relaxed) {
            let temperature = check_trial()?;
            peak_c = peak_c.max(temperature);
            sampled = Instant::now();
            if sampled.duration_since(last.0) >= Duration::from_millis(500) {
                let rate =
                    (passes - last.1) as f64 * scale / sampled.duration_since(last.0).as_secs_f64();
                progress(Sample {
                    at: sampled,
                    limit_mw,
                    temperature,
                    watts: device.power_usage().ok().map(|mw| mw as f32 / 1000.),
                    rate: rate as f32,
                });
                last = (sampled, passes);
            }
        }
    }
    let end = Counters::read(device)?;
    let measurement = Measurement::between(uuid, start, end, clock.elapsed());
    let final_c = check_trial()?;
    if let Some(expected) = limit_mw {
        if device
            .power_management_limit()
            .map_err(NvmlDevice::convert_error)?
            != expected
        {
            return Err(failure("Power limit changed during the trial"));
        }
    }
    peak_c = peak_c.max(final_c);
    let unit = match kind {
        Some(WorkloadKind::Compute) => "GFLOP/s",
        Some(WorkloadKind::Memory) => "GB/s",
        None => "passes/s",
    };
    let rate = passes as f64 * scale / measurement.elapsed_seconds;
    let rate_per_watt = measurement
        .average_power_watts
        .filter(|w| *w > 0.)
        .map(|w| rate / w);
    Ok(Trial {
        measurement,
        limit_mw,
        peak_c,
        final_c,
        passes,
        rate,
        unit: unit.into(),
        rate_per_watt,
    })
}

pub fn limits(original: u32, min: u32, max: u32) -> Result<Vec<u32>> {
    if !(min..=max).contains(&original) || original == min {
        return Err(failure("No lower power limits available"));
    }
    let mut plan = vec![original];
    for percent in [90, 80, 70, 60] {
        let cap = ((original as u64 * percent / 100_000) as u32 * 1000).max(min);
        if cap < *plan.last().unwrap() {
            plan.push(cap);
        }
    }
    Ok(plan)
}

fn restore_failure(
    uuid: &str,
    original: u32,
    error: AppError,
    prior: Option<AppError>,
) -> AppError {
    let prior = prior
        .map(|e| format!(" Original error: {e}."))
        .unwrap_or_default();
    let message = format!("Failed to restore {uuid} to {original} mW: {error}.{prior} Check the limit and restore it with sudo nvidia-smi -i {uuid} -pl {:.3}", original as f64 / 1000.);
    // The GUI may already be closing when the driver rejects the restore.
    log::error!("{message}");
    failure(message)
}

// Restore even after a write whose readback failed. No printing or other
// fallible output occurs while the device is running under a temporary cap.
fn sweep<D, T>(
    uuid: &str,
    device: &mut D,
    plan: &[u32],
    mut set: impl FnMut(&mut D, u32) -> Result<()>,
    mut measure: impl FnMut(&D, u32) -> Result<T>,
) -> Result<Vec<T>> {
    let mut rows = vec![measure(device, plan[0])?];
    let result = (|| -> Result<()> {
        for &cap in &plan[1..] {
            set(device, cap)?;
            rows.push(measure(device, cap)?);
        }
        Ok(())
    })();
    if let Err(err) = set(device, plan[0]) {
        return Err(restore_failure(uuid, plan[0], err, result.err()));
    }
    result?;
    Ok(rows)
}

fn recommend(rows: &[Trial], target: OptimizeTarget) -> Option<u32> {
    let baseline = rows.first()?.rate;
    let floor = match target {
        OptimizeTarget::Efficiency => 0.,
        OptimizeTarget::Performance => 0.95,
        OptimizeTarget::Quiet | OptimizeTarget::Balanced => 0.90,
    };
    rows.iter()
        .filter(|r| r.rate_per_watt.is_some())
        .filter(|r| r.rate >= baseline * floor)
        .max_by(|a, b| match target {
            OptimizeTarget::Efficiency | OptimizeTarget::Balanced | OptimizeTarget::Performance => {
                a.rate_per_watt.partial_cmp(&b.rate_per_watt).unwrap()
            }
            OptimizeTarget::Quiet => b
                .measurement
                .average_power_watts
                .partial_cmp(&a.measurement.average_power_watts)
                .unwrap(),
        })?
        .limit_mw
}

fn profile_toml(uuid: &str, cap: u32) -> Result<String> {
    named_profile(uuid, cap, "cuda-optimized")
}

fn named_profile(uuid: &str, cap: u32, name: &str) -> Result<String> {
    use crate::{
        domain::PowerLimit,
        profiles::{GpuSettings, Profile},
    };
    let settings = GpuSettings::new().with_power_limit(PowerLimit::from_milliwatts(cap));
    let profile = Profile::new(name).with_gpu_settings(uuid, settings);
    profile.validate()?;
    toml::to_string_pretty(&profile).map_err(failure)
}

/// Load only completed, internally consistent power sweeps. Never execute
/// settings embedded in an imported report.
pub fn read_sweep(
    json: &str,
    uuid: &str,
    range: crate::domain::PowerConstraints,
) -> Result<(Report, WorkloadKind)> {
    let mut report: Report = serde_json::from_str(json).map_err(failure)?;
    if report.gpu_uuid != uuid {
        return Err(failure("Report belongs to a different GPU"));
    }
    let caps = &report.planned_limits_mw;
    if report.dry_run
        || !(2..=5).contains(&caps.len())
        || caps.len() != report.trials.len()
        || caps.windows(2).any(|w| w[0] <= w[1])
        || report.seconds_per_trial == 0
    {
        return Err(failure("Expected a completed optimization sweep"));
    }
    let kind = match report.trials[0].unit.as_str() {
        "GFLOP/s" => WorkloadKind::Compute,
        "GB/s" => WorkloadKind::Memory,
        _ => return Err(failure("Unknown workload unit")),
    };
    let unit = report.trials[0].unit.clone();
    for (cap, row) in caps.iter().zip(&mut report.trials) {
        crate::domain::PowerLimit::from_milliwatts(*cap).validate(&range)?;
        let Some(watts) = row.average_watts().filter(|w| *w > 0.) else {
            return Err(failure("Missing power measurement"));
        };
        let efficiency = row.rate / watts;
        if row.measurement.gpu_uuid != uuid
            || row.limit_mw != Some(*cap)
            || row.unit != unit
            || row.rate <= 0.
            || !efficiency.is_finite()
            || efficiency <= 0.
            || row.measurement.elapsed_seconds <= 0.
        {
            return Err(failure("Inconsistent trial data"));
        }
        row.rate_per_watt = Some(efficiency);
    }
    report.recommended_profile_toml = None;
    report.recommended_mw = recommend(&report.trials, OptimizeTarget::Efficiency);
    report.generate_presets(kind)?;
    Ok((report, kind))
}

pub fn execute(
    uuid: String,
    duration: NonZeroU32,
    kind: Option<WorkloadKind>,
    target: Option<OptimizeTarget>,
    running: &AtomicBool,
    dry_run: bool,
) -> Result<Report> {
    execute_with_progress(
        uuid,
        duration,
        kind,
        target,
        running,
        RunMode::Cli { dry_run },
        |_| {},
    )
}

// Use only the driver-reported UUID and a numeric limit. Never pass profile
// text, environment-selected programs or a shell command to sudo.
fn write_cap(device: &mut Device<'_>, cap: u32, allow_sudo: bool) -> Result<()> {
    if device.power_management_limit().ok() == Some(cap) {
        return Ok(());
    }
    match device.set_power_management_limit(cap) {
        Ok(()) => {}
        Err(nvml_wrapper::error::NvmlError::NoPermission) if allow_sudo => {
            let uuid = device.uuid().map_err(NvmlDevice::convert_error)?;
            let result = std::process::Command::new("/usr/bin/sudo")
                .args([
                    "-n",
                    "--",
                    "/usr/bin/nvidia-smi",
                    "-i",
                    &uuid,
                    "-pl",
                    &format!("{:.3}", cap as f64 / 1000.),
                ])
                .stdin(std::process::Stdio::null())
                .output()?;
            if !result.status.success() {
                return Err(failure(format!(
                    "Power limit command failed. {} {}",
                    String::from_utf8_lossy(&result.stderr).trim(),
                    String::from_utf8_lossy(&result.stdout).trim()
                )));
            }
        }
        Err(e) => return Err(NvmlDevice::convert_error(e).into()),
    }
    if device
        .power_management_limit()
        .map_err(NvmlDevice::convert_error)?
        != cap
    {
        return Err(failure(format!("Driver did not confirm {cap} mW")));
    }
    Ok(())
}

/// Apply one explicitly confirmed setting, rejecting stale GUI state.
pub fn apply_cap(uuid: &str, expected: u32, cap: u32, allow_sudo: bool) -> Result<()> {
    let _lock = GpuMutationGuard::acquire(&[uuid.to_owned()], "GUI optimization")?;
    let manager = NvmlManager::new()?;
    let mut device = manager
        .nvml()
        .device_by_uuid(uuid)
        .map_err(NvmlDevice::convert_error)?;
    let range = device
        .power_management_limit_constraints()
        .map_err(NvmlDevice::convert_error)?;
    if !(range.min_limit..=range.max_limit).contains(&cap) {
        return Err(failure("Limit outside the driver range"));
    }
    if device
        .power_management_limit()
        .map_err(NvmlDevice::convert_error)?
        != expected
    {
        return Err(failure("Power limit changed. Refresh and try again."));
    }
    if let Err(err) = write_cap(&mut device, cap, allow_sudo) {
        if let Err(restore) = write_cap(&mut device, expected, allow_sudo) {
            return Err(restore_failure(uuid, expected, restore, Some(err)));
        }
        return Err(err);
    }
    Ok(())
}

pub enum RunMode<'a> {
    Cli { dry_run: bool },
    Confirmed { plan: &'a [u32], allow_sudo: bool },
}

pub fn execute_with_progress(
    uuid: String,
    duration: NonZeroU32,
    kind: Option<WorkloadKind>,
    target: Option<OptimizeTarget>,
    running: &AtomicBool,
    mode: RunMode<'_>,
    mut progress: impl FnMut(Sample),
) -> Result<Report> {
    let dry_run = matches!(mode, RunMode::Cli { dry_run: true });
    let manager = NvmlManager::new()?;
    let _guard = if target.is_some() && !dry_run {
        Some(GpuMutationGuard::acquire(
            std::slice::from_ref(&uuid),
            "optimize",
        )?)
    } else {
        None
    };
    let mut device = manager
        .nvml()
        .device_by_uuid(uuid.as_str())
        .map_err(NvmlDevice::convert_error)?;
    let mut report = Report {
        gpu_uuid: uuid.clone(),
        planned_limits_mw: vec![],
        trials: vec![],
        recommended_mw: None,
        dry_run,
        seconds_per_trial: duration.get(),
        recommended_profile_toml: None,
        presets: Vec::new(),
    };
    if target.is_some() {
        let current = device
            .power_management_limit()
            .map_err(NvmlDevice::convert_error)?;
        let range = device
            .power_management_limit_constraints()
            .map_err(NvmlDevice::convert_error)?;
        report.planned_limits_mw = limits(current, range.min_limit, range.max_limit)?;
    }
    let allow_sudo = matches!(
        mode,
        RunMode::Confirmed {
            allow_sudo: true,
            ..
        }
    );
    if let RunMode::Confirmed { plan: expected, .. } = mode {
        if report.planned_limits_mw != expected {
            return Err(failure(
                "Power settings changed. Review the new limits and try again.",
            ));
        }
    }
    if dry_run {
        return Ok(report);
    }
    check(&device, running)?;
    let mut work = Workload::new(&uuid, kind == Some(WorkloadKind::Compute)).map_err(failure)?;
    let duration = Duration::from_secs(duration.get().into());
    if let Some(target) = target {
        report.trials = sweep(
            &uuid,
            &mut device,
            &report.planned_limits_mw,
            |device, cap| write_cap(device, cap, allow_sudo),
            |device, cap| {
                let row = trial(
                    device,
                    &mut work,
                    kind,
                    duration,
                    running,
                    TrialSettings {
                        limit_mw: Some(cap),
                        fans: None,
                    },
                    &mut progress,
                )?;
                if row.rate_per_watt.is_none() {
                    return Err(failure(
                        "Optimization requires a working GPU energy counter",
                    ));
                }
                Ok(row)
            },
        )?;
        report.generate_presets(
            kind.ok_or_else(|| failure("Power sweeps require a compute or memory workload"))?,
        )?;
        report.recommended_mw = recommend(&report.trials, target);
        if let Some(cap) = report.recommended_mw {
            report.recommended_profile_toml = Some(profile_toml(&uuid, cap)?);
        }
    } else {
        report.trials.push(trial(
            &device,
            &mut work,
            kind,
            duration,
            running,
            TrialSettings {
                limit_mw: device.power_management_limit().ok(),
                fans: None,
            },
            &mut progress,
        )?);
    }
    Ok(report)
}

pub fn run(
    duration: NonZeroU32,
    kind: Option<WorkloadKind>,
    target: Option<OptimizeTarget>,
    format: OutputFormat,
    selector: &GpuSelector,
    dry_run: bool,
) -> Result<()> {
    let running = install_shutdown_handler()?;
    let uuid = single_gpu(&NvmlManager::new()?, selector)?;
    let report = execute(uuid, duration, kind, target, &running, dry_run)?;
    if matches!(format, OutputFormat::Json) {
        println!("{}", serde_json::to_string(&report).map_err(failure)?);
    } else {
        println!("{}", report.gpu_uuid);
        if dry_run {
            println!(
                "Dry run, {duration}s per trial. Planned caps (mW) {:?}",
                report.planned_limits_mw
            );
        }
        for row in report.trials {
            println!("{}", row.summary());
        }
        for preset in report.presets {
            println!(
                "{:?}  {:.3} W",
                preset.target,
                preset.limit_mw as f64 / 1000.
            );
        }
        if let Some(cap) = report.recommended_mw {
            println!(
                "Recommended {:.3} W. Original limit restored.",
                cap as f64 / 1000.
            );
        }
    }
    Ok(())
}

impl Trial {
    pub fn average_watts(&self) -> Option<f64> {
        self.measurement.average_power_watts
    }

    pub fn summary(&self) -> String {
        let number = |v: Option<f64>| v.map_or_else(|| "N/A".into(), |x| format!("{x:.2}"));
        format!(
            "{} W cap | {:.2} {} | {} W avg | {} {}/W | {} °C peak | {} passes in {:.2}s",
            number(self.limit_mw.map(|mw| mw as f64 / 1000.)),
            self.rate,
            self.unit,
            number(self.measurement.average_power_watts),
            number(self.rate_per_watt),
            self.unit,
            self.peak_c,
            self.passes,
            self.measurement.elapsed_seconds
        )
    }
}

pub(super) fn single_gpu(manager: &NvmlManager, selector: &GpuSelector) -> Result<String> {
    let mut uuids = select_gpu_uuids(manager, selector)?;
    if uuids.len() != 1 {
        return Err(failure("Select one GPU with --gpu or --gpu-uuid"));
    }
    Ok(uuids.remove(0))
}

pub(super) fn calibrate(
    manager: &NvmlManager,
    selector: &GpuSelector,
    duration: NonZeroU32,
    format: OutputFormat,
    dry_run: bool,
) -> Result<()> {
    use crate::{
        domain::{FanCurve, FanCurvePoint, FanSpeed},
        profiles::{GpuSettings, Profile},
        services::ProfileController,
    };
    let running = install_shutdown_handler()?;
    let uuid = single_gpu(manager, selector)?;
    let ids = std::slice::from_ref(&uuid);
    let _guard = (!dry_run)
        .then(|| GpuMutationGuard::acquire(ids, "fan calibrate"))
        .transpose()?;
    let device = manager
        .nvml()
        .device_by_uuid(uuid.as_str())
        .map_err(NvmlDevice::convert_error)?;
    let monitor = crate::nvml::GpuManager::device_by_uuid(manager, &uuid)?;
    let count = device.num_fans().map_err(NvmlDevice::convert_error)?;
    if count == 0 {
        return Err(failure("No controllable fans found"));
    }
    let mut floor = 50;
    for i in 0..count {
        floor = floor.max(device.fan_speed(i).map_err(NvmlDevice::convert_error)?);
    }
    let speeds: Vec<u8> = [50, 65, 80, 95]
        .into_iter()
        .filter(|&s| u32::from(s) >= floor)
        .collect();
    if speeds.len() < 2 {
        return Err(failure("Fan speed already too high for calibration"));
    }
    let mut controller = ProfileController::new_by_uuids(manager, ids, dry_run)?;
    let mut work = if dry_run {
        None
    } else {
        check(&device, &running)?;
        Some(Workload::new(&uuid, true).map_err(failure)?)
    };
    let mut results = Vec::new();
    let result = (|| -> Result<()> {
        for &percent in &speeds {
            check(&device, &running)?;
            let speed = FanSpeed::new(percent)?;
            let curve = FanCurve::new(vec![FanCurvePoint::new(30, speed)], speed)?;
            let profile = Profile::new("calibration")
                .with_gpu_settings(&uuid, GpuSettings::new().with_fan_curve(curve));
            controller.apply_profile(&profile)?;
            if let Some(ref mut work) = work {
                let start = Instant::now();
                loop {
                    check(&device, &running)?;
                    if fans_ready(
                        &monitor,
                        count,
                        percent,
                        start.elapsed() < Duration::from_secs(5),
                    )? {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                let row = trial(
                    &device,
                    work,
                    Some(WorkloadKind::Compute),
                    Duration::from_secs(duration.get().into()),
                    &running,
                    TrialSettings {
                        limit_mw: device.power_management_limit().ok(),
                        fans: Some((&monitor, count, percent)),
                    },
                    &mut |_| {},
                )?;
                results.push((percent, row));
            }
        }
        Ok(())
    })();
    if controller.active_profile().is_some() {
        controller.restore()?;
    }
    result?;
    if matches!(format, OutputFormat::Json) {
        println!(
            "{}",
            serde_json::json!({"gpu_uuid":uuid,"dry_run":dry_run,"fan_percent":speeds,"results":results})
        );
    } else {
        println!("{uuid} | fan targets {speeds:?}% | {duration}s each");
        if dry_run {
            println!("Dry run, no changes made.");
        }
        for (percent, row) in results {
            println!("{percent}% | {} °C final | {}", row.final_c, row.summary());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::args::Cli;
    use clap::Parser;

    #[test]
    fn generated_profile_round_trips_with_exact_milliwatts() {
        let profile: crate::profiles::Profile =
            toml::from_str(&profile_toml("GPU-test", 200500).unwrap()).unwrap();
        let settings = profile.settings_for("GPU-test").unwrap();
        assert!(settings.apply_power_limit);
        assert_eq!(settings.power_limit.unwrap().as_milliwatts(), 200500);
        assert!(!settings.apply_fan_curve);
        assert!(profile.settings_for("GPU-other").is_none());
    }

    #[test]
    fn import_checks_identity_caps_and_units_and_recomputes_efficiency() {
        use crate::domain::{PowerConstraints, PowerLimit};
        let range = PowerConstraints::new(
            PowerLimit::from_watts(100),
            PowerLimit::from_watts(300),
            PowerLimit::from_watts(250),
        );
        let trial = |limit: u32| {
            serde_json::json!({
                "gpu_uuid":"GPU-A","elapsed_seconds":10.,"average_power_watts":limit as f64/1000.,
                "throttle_seconds":{},"limit_mw":limit,"peak_c":60,"final_c":59,
                "passes":10,"rate":100.,"unit":"GB/s","rate_per_watt":999.
            })
        };
        let json = serde_json::json!({
            "gpu_uuid":"GPU-A","planned_limits_mw":[250000,200000],
            "trials":[trial(250000),trial(200000)],"dry_run":false,"seconds_per_trial":10,
            "recommended_profile_toml":"untrusted","recommended_mw":250000
        });
        let import = |value: &serde_json::Value| read_sweep(&value.to_string(), "GPU-A", range);
        let (report, kind) = import(&json).unwrap();
        assert_eq!(kind, WorkloadKind::Memory);
        assert_eq!(report.trials[1].rate_per_watt, Some(0.5));
        assert_eq!(report.recommended_mw, Some(200000));
        assert!(report.recommended_profile_toml.is_none());
        assert_eq!(report.presets.len(), 4);
        for preset in &report.presets {
            let profile: crate::profiles::Profile = toml::from_str(&preset.profile_toml).unwrap();
            assert_eq!(profile.name, preset.name);
            assert!(preset.name.starts_with("CUDA-memory-"));
            assert_eq!(
                profile
                    .settings_for("GPU-A")
                    .unwrap()
                    .power_limit
                    .unwrap()
                    .as_milliwatts(),
                preset.limit_mw
            );
        }
        for (key, bad) in [
            ("gpu_uuid", serde_json::json!("GPU-B")),
            ("unit", serde_json::json!("GFLOP/s")),
            ("limit_mw", serde_json::json!(225000)),
            ("average_power_watts", serde_json::json!(0)),
        ] {
            let mut invalid = json.clone();
            invalid["trials"][1][key] = bad;
            assert!(import(&invalid).is_err());
        }
        assert!(read_sweep(&json.to_string(), "GPU-B", range).is_err());
    }

    #[test]
    fn commands_validate_arguments() {
        for command in ["stress", "benchmark", "optimize", "memtest"] {
            assert!(Cli::try_parse_from(["nvctl", command, "--duration", "0"]).is_err());
            assert!(Cli::try_parse_from(["nvctl", command, "--gpu", "0"]).is_ok());
        }
        assert!(Cli::try_parse_from(["nvctl", "fan", "calibrate", "--dry-run"]).is_ok());
        assert!(Cli::try_parse_from(["nvctl", "benchmark", "--type", "bandwidth"]).is_ok());
    }

    #[test]
    fn caps_are_bounded_and_unique() {
        assert_eq!(
            limits(400500, 250000, 450000).unwrap(),
            [400500, 360000, 320000, 280000, 250000]
        );
        assert_eq!(limits(100500, 100000, 200000).unwrap(), [100500, 100000]);
        assert!(limits(100000, 100000, 200000).is_err());
        assert!(limits(300000, 100000, 200000).is_err());
    }

    #[test]
    fn calibration_rejects_external_policy_or_speed_changes() {
        assert!(spinning_fast_enough(91, 95));
        assert!(!spinning_fast_enough(85, 95));
        assert!(!spinning_fast_enough(0, 50));
        assert!(verify_fan(0, 65, true, 65).is_ok());
        assert!(verify_fan(0, 65, false, 65).is_err());
        assert!(verify_fan(1, 65, true, 50).is_err());
    }

    #[test]
    fn restore_after_success_cancellation_or_write_failure() {
        for fail in ["none", "write", "measure", "restore", "baseline"] {
            let mut writes = Vec::new();
            let result = sweep(
                "GPU-test",
                &mut writes,
                &[200500, 180000, 160000],
                |writes, cap| {
                    writes.push(cap);
                    if (cap == 180000 && fail == "write") || (cap == 200500 && fail == "restore") {
                        return Err(failure("write failed"));
                    }
                    Ok(())
                },
                |_, cap| {
                    if (cap == 180000 && fail == "measure") || (cap == 200500 && fail == "baseline")
                    {
                        return Err(failure("cancelled"));
                    }
                    Ok(cap)
                },
            );
            assert_eq!(result.is_ok(), fail == "none");
            if fail == "baseline" {
                assert!(writes.is_empty());
            } else {
                assert_eq!(writes.last(), Some(&200500));
            }
            if fail == "restore" {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("restore GPU-test to 200500 mW"));
                assert!(error.contains("nvidia-smi -i GPU-test -pl 200.500"));
            }
        }
    }

    #[test]
    fn quiet_preserves_throughput_and_efficiency_ranks_by_work_per_joule() {
        let rows = [
            (100., 200., 250000),
            (91., 140., 180000),
            (70., 90., 110000),
        ]
        .map(|(rate, watts, cap)| Trial {
            limit_mw: Some(cap),
            peak_c: 45,
            final_c: 43,
            passes: 1,
            rate,
            unit: "GB/s".into(),
            rate_per_watt: Some(rate / watts),
            measurement: Measurement::between(
                String::new(),
                Counters::default(),
                Counters::default(),
                Duration::from_secs(1),
            ),
        });
        let mut rows = rows;
        for row in &mut rows {
            row.measurement.average_power_watts = Some(row.rate / row.rate_per_watt.unwrap());
        }
        assert_eq!(recommend(&rows, OptimizeTarget::Efficiency), Some(110000));
        assert_eq!(recommend(&rows, OptimizeTarget::Quiet), Some(180000));
        assert_eq!(recommend(&rows, OptimizeTarget::Performance), Some(250000));
        assert_eq!(recommend(&rows, OptimizeTarget::Balanced), Some(180000));
    }
}
