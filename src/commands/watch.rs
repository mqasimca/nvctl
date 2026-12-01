//! Stream one timestamped record per selected GPU per sampling round.

use super::runtime::{install_shutdown_handler, wait_while_running};
use super::selection::{select_gpu_uuids, GpuSelector};
use crate::cli::args::OutputFormat;
use crate::error::{AppError, Result};
use crate::nvml::{GpuDevice, GpuManager, NvmlManager};
use crate::services::telemetry::Telemetry;
use chrono::Utc;
use serde::Serialize;
use std::io::{self, Write};
use std::num::{NonZeroU32, NonZeroU64};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Serialize)]
struct Sample<'a> {
    timestamp: chrono::DateTime<Utc>,
    gpu_uuid: &'a str,
    gpu_index: u32,
    temperature_celsius: i32,
    power_watts: f64,
    utilization_percent: u8,
    fan_speed_percent: Vec<u8>,
}

pub fn run_watch(
    interval: NonZeroU32,
    count: Option<NonZeroU64>,
    format: OutputFormat,
    selector: &GpuSelector,
) -> Result<()> {
    let manager = NvmlManager::new()?;
    let running = install_shutdown_handler()?;
    match stream(
        &manager,
        selector,
        Duration::from_secs(interval.get().into()),
        count,
        format,
        &running,
        &mut io::stdout().lock(),
    ) {
        Err(AppError::Io(e)) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

fn stream(
    manager: &impl GpuManager,
    selector: &GpuSelector,
    interval: Duration,
    mut count: Option<NonZeroU64>,
    format: OutputFormat,
    running: &AtomicBool,
    out: &mut impl Write,
) -> Result<()> {
    let targets = select_gpu_uuids(manager, selector)?;
    if matches!(format, OutputFormat::Table) {
        writeln!(
            out,
            "TIME (UTC)  GPU  UUID  TEMP (°C)  POWER (W)  UTIL (%)  FANS (%)"
        )?;
    }
    while running.load(Ordering::Relaxed) {
        for uuid in &targets {
            let device = manager.device_by_uuid(uuid)?;
            let telemetry = Telemetry::read(&device)?;
            let sample = Sample {
                timestamp: Utc::now(),
                gpu_uuid: uuid,
                gpu_index: device.index(),
                temperature_celsius: telemetry.temperature.as_celsius(),
                power_watts: telemetry.power_usage.as_watts_f64(),
                utilization_percent: telemetry.utilization.gpu_percent(),
                fan_speed_percent: telemetry
                    .fan_speeds
                    .iter()
                    .map(|speed| speed.as_percentage())
                    .collect(),
            };
            match format {
                OutputFormat::Json => {
                    serde_json::to_writer(&mut *out, &sample).map_err(io::Error::from)?;
                    writeln!(out)?;
                }
                OutputFormat::Compact => writeln!(
                    out,
                    "{} {} {}°C {:.2}W {}% fans={:?}",
                    sample.timestamp.to_rfc3339(),
                    uuid,
                    sample.temperature_celsius,
                    sample.power_watts,
                    sample.utilization_percent,
                    sample.fan_speed_percent
                )?,
                OutputFormat::Table => writeln!(
                    out,
                    "{}  {}  {}  {}  {:.2}  {}  {:?}",
                    sample.timestamp.format("%H:%M:%S"),
                    sample.gpu_index,
                    uuid,
                    sample.temperature_celsius,
                    sample.power_watts,
                    sample.utilization_percent,
                    sample.fan_speed_percent
                )?,
            }
        }
        out.flush()?;
        if let Some(left) = count {
            count = NonZeroU64::new(left.get() - 1);
            if count.is_none() {
                break;
            }
        }
        wait_while_running(running, interval);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::args::Cli;
    use crate::mock::MockManager;
    use clap::Parser;

    #[test]
    fn count_means_rounds_and_json_lines_have_units_and_identity() {
        let mut out = Vec::new();
        stream(
            &MockManager::new(2),
            &GpuSelector::All,
            Duration::ZERO,
            NonZeroU64::new(2),
            OutputFormat::Json,
            &AtomicBool::new(true),
            &mut out,
        )
        .unwrap();
        let rows: Vec<serde_json::Value> = std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(rows.len(), 4);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row["gpu_index"], i % 2);
            assert_eq!(row["gpu_uuid"], format!("GPU-MOCK-{:04}", i % 2));
            assert_eq!(row["temperature_celsius"], 45);
            assert_eq!(row["power_watts"], 150.0);
            assert_eq!(row["fan_speed_percent"], serde_json::json!([50, 50]));
            assert!(row["utilization_percent"].as_u64().unwrap() <= 100);
            assert!(
                chrono::DateTime::parse_from_rfc3339(row["timestamp"].as_str().unwrap()).is_ok()
            );
        }
    }

    #[test]
    fn respects_selection_output_mode_and_stop_signal() {
        for (format, lines) in [(OutputFormat::Table, 2), (OutputFormat::Compact, 1)] {
            let mut out = Vec::new();
            stream(
                &MockManager::new(2),
                &GpuSelector::Index(1),
                Duration::ZERO,
                NonZeroU64::new(1),
                format,
                &AtomicBool::new(true),
                &mut out,
            )
            .unwrap();
            let text = String::from_utf8(out).unwrap();
            assert_eq!(text.lines().count(), lines);
            assert!(text.contains("GPU-MOCK-0001"));
        }
        let mut out = Vec::new();
        stream(
            &MockManager::new(1),
            &GpuSelector::All,
            Duration::ZERO,
            None,
            OutputFormat::Json,
            &AtomicBool::new(false),
            &mut out,
        )
        .unwrap();
        assert!(out.is_empty());
        for arg in ["--interval", "--count"] {
            assert!(Cli::try_parse_from(["nvctl", "watch", arg, "0"]).is_err());
        }
    }
}
