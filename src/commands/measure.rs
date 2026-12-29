//! Measure changes in cumulative whole-GPU counters over a shared interval.

use super::runtime::{install_shutdown_handler, wait_while_running};
use super::selection::{select_gpu_uuids, GpuSelector};
use crate::cli::args::OutputFormat;
use crate::error::{NvmlError, Result};
use crate::nvml::{NvmlDevice, NvmlManager};
use nvml_wrapper::{enums::device::SampleValue, structs::device::FieldId, Device};
use nvml_wrapper_sys::bindings::field_id::{
    NVML_FI_DEV_PERF_POLICY_POWER, NVML_FI_DEV_PERF_POLICY_SYNC_BOOST,
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io::{self, Write},
    num::NonZeroU32,
    time::{Duration, Instant},
};

// NVIDIA nvml.h defines all five clock-event durations in ns. The last three
// field IDs were added after the header used by nvml-wrapper-sys 0.9.
const REASONS: [(&str, u32); 5] = [
    ("sw_power_cap", NVML_FI_DEV_PERF_POLICY_POWER),
    ("sync_boost", NVML_FI_DEV_PERF_POLICY_SYNC_BOOST),
    ("sw_thermal_slowdown", 269),
    ("hw_thermal_slowdown", 270),
    ("hw_power_brake_slowdown", 271),
];

#[derive(Default)]
pub(super) struct Counters {
    energy_mj: Option<u64>,
    throttle_ns: [Option<u64>; REASONS.len()],
}

fn optional<T>(
    result: std::result::Result<T, nvml_wrapper::error::NvmlError>,
) -> Result<Option<T>> {
    match result.map_err(NvmlDevice::convert_error) {
        Ok(value) => Ok(Some(value)),
        Err(NvmlError::NotSupported(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

impl Counters {
    pub(super) fn read(device: &Device<'_>) -> Result<Self> {
        let mut counters = Self {
            energy_mj: optional(device.total_energy_consumption())?,
            ..Self::default()
        };
        let ids = REASONS.map(|(_, id)| FieldId(id));
        if let Some(fields) = optional(device.field_values_for(&ids))? {
            for (counter, field) in counters.throttle_ns.iter_mut().zip(fields) {
                *counter = match optional(field.and_then(|f| f.value))? {
                    Some(SampleValue::U64(n)) => Some(n),
                    Some(SampleValue::U32(n)) => Some(n.into()),
                    None => None,
                    Some(_) => {
                        return Err(NvmlError::InvalidArgument(
                            "Unexpected clock-event counter type".into(),
                        )
                        .into())
                    }
                };
            }
        }
        Ok(counters)
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "cuda", derive(serde::Deserialize))]
pub(super) struct Measurement {
    pub(super) gpu_uuid: String,
    pub(super) elapsed_seconds: f64,
    pub(super) whole_gpu_energy_wh: Option<f64>,
    pub(super) average_power_watts: Option<f64>,
    pub(super) throttle_seconds: BTreeMap<String, Option<f64>>,
}

impl Measurement {
    pub(super) fn between(uuid: String, start: Counters, end: Counters, elapsed: Duration) -> Self {
        // The energy counter spans a driver lifetime. After a detected reset,
        // even a throttle counter above its previous value has no valid baseline.
        let start = match (start.energy_mj, end.energy_mj) {
            (Some(before), Some(after)) if after < before => Counters::default(),
            _ => start,
        };
        let delta = |a: Option<u64>, b: Option<u64>| b?.checked_sub(a?);
        let joules = delta(start.energy_mj, end.energy_mj).map(|mj| mj as f64 / 1000.0);
        let elapsed_seconds = elapsed.as_secs_f64();
        Self {
            gpu_uuid: uuid,
            elapsed_seconds,
            whole_gpu_energy_wh: joules.map(|j| j / 3600.0),
            average_power_watts: joules
                .filter(|_| !elapsed.is_zero())
                .map(|j| j / elapsed_seconds),
            throttle_seconds: REASONS
                .iter()
                .enumerate()
                .map(|(i, (name, _))| {
                    (
                        (*name).to_owned(),
                        delta(start.throttle_ns[i], end.throttle_ns[i]).map(|ns| ns as f64 / 1e9),
                    )
                })
                .collect(),
        }
    }
}

fn write_report(
    out: &mut impl Write,
    rows: &[Measurement],
    format: OutputFormat,
) -> io::Result<()> {
    if matches!(format, OutputFormat::Json) {
        serde_json::to_writer(&mut *out, rows)?;
        return writeln!(out);
    }
    let number = |v: Option<f64>| v.map_or_else(|| "N/A".into(), |x| format!("{x:.6}"));
    for row in rows {
        let sep = if matches!(format, OutputFormat::Compact) {
            " "
        } else {
            "\n  "
        };
        write!(
            out,
            "{}{sep}elapsed={:.3}s{sep}whole_gpu_energy_Wh={}{sep}average_power_W={}",
            row.gpu_uuid,
            row.elapsed_seconds,
            number(row.whole_gpu_energy_wh),
            number(row.average_power_watts)
        )?;
        for (reason, seconds) in &row.throttle_seconds {
            write!(out, "{sep}{reason}_s={}", number(*seconds))?;
        }
        writeln!(out)?;
    }
    Ok(())
}

pub fn run_measure(
    duration: NonZeroU32,
    format: OutputFormat,
    selector: &GpuSelector,
) -> Result<()> {
    let manager = NvmlManager::new()?;
    let running = install_shutdown_handler()?;
    let mut baselines = Vec::new();
    for uuid in select_gpu_uuids(&manager, selector)? {
        let device = manager
            .nvml()
            .device_by_uuid(uuid.as_str())
            .map_err(NvmlDevice::convert_error)?;
        let counters = Counters::read(&device)?;
        baselines.push((uuid, device, counters, Instant::now()));
    }
    wait_while_running(&running, Duration::from_secs(duration.get().into()));
    let mut rows = Vec::with_capacity(baselines.len());
    for (uuid, device, baseline, start) in baselines {
        let end = Counters::read(&device)?;
        rows.push(Measurement::between(uuid, baseline, end, start.elapsed()));
    }
    write_report(&mut io::stdout().lock(), &rows, format)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::args::Cli;
    use clap::Parser;

    #[test]
    fn cli_accepts_both_event_formats_and_requires_positive_duration() {
        for args in [
            vec!["events", "--json"],
            vec!["events", "--format", "json"],
            vec!["measure", "--duration", "1"],
        ] {
            Cli::try_parse_from(std::iter::once("nvctl").chain(args)).unwrap();
        }
        for args in [
            vec!["measure"],
            vec!["measure", "--duration", "0"],
            vec!["events", "--json", "--format", "compact"],
        ] {
            assert!(Cli::try_parse_from(std::iter::once("nvctl").chain(args)).is_err());
        }
    }

    #[test]
    fn reports_units_overlap_and_missing_or_decreasing_fields_independently() {
        let baseline = Counters {
            energy_mj: Some(10),
            throttle_ns: [Some(0), Some(0), None, Some(50), Some(1)],
        };
        let end = Counters {
            energy_mj: Some(3_600_010),
            throttle_ns: [
                Some(9_000_000_000),
                Some(8_000_000_000),
                Some(0),
                Some(5),
                Some(1),
            ],
        };
        let row = Measurement::between("GPU-A".into(), baseline, end, Duration::from_secs(10));
        assert_eq!(row.whole_gpu_energy_wh, Some(1.0));
        assert_eq!(row.average_power_watts, Some(360.0));
        for ((reason, _), expected) in
            REASONS
                .iter()
                .zip([Some(9.0), Some(8.0), None, None, Some(0.0)])
        {
            assert_eq!(row.throttle_seconds[*reason], expected);
        }
        for format in [
            OutputFormat::Table,
            OutputFormat::Compact,
            OutputFormat::Json,
        ] {
            let mut out = Vec::new();
            write_report(&mut out, std::slice::from_ref(&row), format).unwrap();
            let text = String::from_utf8(out).unwrap();
            if matches!(format, OutputFormat::Json) {
                let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!(v[0]["gpu_uuid"], "GPU-A");
                assert_eq!(
                    v[0]["throttle_seconds"]["sw_thermal_slowdown"],
                    serde_json::Value::Null
                );
                assert_eq!(v[0]["throttle_seconds"]["hw_power_brake_slowdown"], 0.0);
            } else {
                assert!(text.contains("sw_thermal_slowdown_s=N/A"));
                assert!(text.contains("average_power_W=360.000000"));
                assert_eq!(
                    text.lines().count(),
                    if matches!(format, OutputFormat::Compact) {
                        1
                    } else {
                        9
                    }
                );
            }
        }
    }

    #[test]
    fn missing_and_reset_energy_do_not_wrap_and_zero_elapsed_has_no_average() {
        for (before, after, wh) in [
            (None, Some(1), None),
            (Some(10), Some(9), None),
            (Some(0), Some(0), Some(0.0)),
        ] {
            let sample = |energy_mj| Counters {
                energy_mj,
                ..Counters::default()
            };
            let row =
                Measurement::between(String::new(), sample(before), sample(after), Duration::ZERO);
            assert_eq!(row.whole_gpu_energy_wh, wh);
            assert_eq!(row.average_power_watts, None);
        }
    }

    #[test]
    fn a_driver_energy_reset_invalidates_even_increasing_throttle_counters() {
        let start = Counters {
            energy_mj: Some(1000),
            throttle_ns: [Some(1); 5],
        };
        let end = Counters {
            energy_mj: Some(50),
            throttle_ns: [Some(10); 5],
        };
        let row = Measurement::between("GPU".into(), start, end, Duration::from_secs(1));
        assert_eq!(row.whole_gpu_energy_wh, None);
        assert_eq!(row.average_power_watts, None);
        assert!(row.throttle_seconds.values().all(Option::is_none));
    }

    #[test]
    fn unsupported_is_optional_but_driver_errors_propagate() {
        use nvml_wrapper::error::NvmlError as Driver;
        assert_eq!(optional::<u64>(Err(Driver::NotSupported)).unwrap(), None);
        assert_eq!(optional(Ok(0)).unwrap(), Some(0));
        assert!(optional::<u64>(Err(Driver::GpuLost)).is_err());
    }
}
