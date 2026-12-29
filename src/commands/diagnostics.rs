//! Extended VRAM coverage with bounded allocations and complete pattern passes.
use super::{
    benchmark::{check, failure, single_gpu},
    runtime::install_shutdown_handler,
    GpuSelector,
};
use crate::{
    cli::args::OutputFormat,
    nvml::{NvmlDevice, NvmlManager},
    Result,
};
use nvctl_cuda::{MemoryTest, CHUNK_MIB, PATTERNS};
use serde::Serialize;
use std::{
    num::NonZeroU32,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

#[derive(Debug, Serialize)]
pub struct Diagnostics {
    pub gpu_uuid: String,
    pub free_mib: u64,
    pub planned_mib: u64,
    pub verified_mib: u64,
    pub completed_passes: usize,
    pub patterns: Vec<&'static str>,
    pub peak_c: u32,
    pub elapsed_seconds: f64,
    pub dry_run: bool,
}

fn plan(free: u64, percent: u8) -> Result<u64> {
    if !(1..=90).contains(&percent) {
        return Err(failure("Select 1–90% of free VRAM"));
    }
    let chunks = (free * u64::from(percent) / 100).min(free.saturating_sub(512)) / CHUNK_MIB;
    if chunks == 0 {
        return Err(failure(
            "Insufficient free VRAM for a 32 MiB chunk and 512 MiB reserve",
        ));
    }
    Ok(chunks)
}

impl Diagnostics {
    pub fn summary(&self) -> String {
        if self.dry_run {
            return format!(
                "Dry run • {} MiB planned from {} MiB free",
                self.planned_mib, self.free_mib
            );
        }
        format!(
            "{} MiB verified • {} passes • {} patterns • {} °C peak • {:.1}s",
            self.verified_mib,
            self.completed_passes,
            self.patterns.len(),
            self.peak_c,
            self.elapsed_seconds
        )
    }
}

pub fn test_memory(
    uuid: String,
    percent: u8,
    seconds: NonZeroU32,
    running: &AtomicBool,
    dry_run: bool,
    mut progress: impl FnMut(String),
) -> Result<Diagnostics> {
    let manager = NvmlManager::new()?;
    let device = manager
        .nvml()
        .device_by_uuid(uuid.as_str())
        .map_err(NvmlDevice::convert_error)?;
    let free = || {
        device
            .memory_info()
            .map(|m| m.free >> 20)
            .map_err(NvmlDevice::convert_error)
    };
    let free_mib = free()?;
    let chunks = plan(free_mib, percent)?;
    let mut report = Diagnostics {
        gpu_uuid: uuid,
        free_mib,
        planned_mib: chunks * CHUNK_MIB,
        verified_mib: 0,
        completed_passes: 0,
        patterns: vec![],
        peak_c: 0,
        elapsed_seconds: 0.,
        dry_run,
    };
    if dry_run {
        return Ok(report);
    }
    let mut sample = || -> Result<()> {
        report.peak_c = report.peak_c.max(check(&device, running)?);
        Ok(())
    };
    sample()?;
    let mut test = MemoryTest::new(&report.gpu_uuid).map_err(failure)?;
    progress(format!("Allocating {} MiB", report.planned_mib));
    for _ in 0..chunks {
        sample()?;
        if free()? < 512 + CHUNK_MIB {
            return Err(failure(
                "Free VRAM changed during allocation. Try a lower percentage.",
            ));
        }
        test.allocate_chunk().map_err(failure)?;
    }
    let start = Instant::now();
    let minimum = Duration::from_secs(seconds.get().into());
    // Finish at least one full suite, even when a slow transfer exceeds the requested duration.
    while report.completed_passes < PATTERNS.len() || start.elapsed() < minimum {
        let pass = report.completed_passes;
        let name = PATTERNS[pass % PATTERNS.len()];
        for write in [true, false] {
            let phase = if write { "Writing" } else { "Checking" };
            progress(format!(
                "{phase} {name} • {} MiB • pass {}",
                report.planned_mib,
                pass + 1
            ));
            for i in 0..chunks as usize {
                sample()?;
                if write {
                    test.write(i, pass)
                } else {
                    test.verify(i, pass)
                }
                .map_err(failure)?;
            }
        }
        report.completed_passes += 1;
        if pass < PATTERNS.len() {
            report.patterns.push(name);
        }
    }
    sample()?;
    report.elapsed_seconds = start.elapsed().as_secs_f64();
    report.verified_mib = report.planned_mib;
    Ok(report)
}

pub fn run(
    selector: &GpuSelector,
    percent: u8,
    duration: NonZeroU32,
    format: OutputFormat,
    dry_run: bool,
) -> Result<()> {
    let running = install_shutdown_handler()?;
    let uuid = single_gpu(&NvmlManager::new()?, selector)?;
    let report = test_memory(uuid, percent, duration, &running, dry_run, |_| {})?;
    if matches!(format, OutputFormat::Json) {
        println!("{}", serde_json::to_string(&report).map_err(failure)?);
    } else {
        println!("{} • {}", report.gpu_uuid, report.summary());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rounds_down_and_reserves_free_memory() {
        assert_eq!(plan(16000, 75).unwrap() * CHUNK_MIB, 12000);
        assert_eq!(plan(1024, 90).unwrap() * CHUNK_MIB, 512);
        for (free, percent) in [(543, 90), (10000, 0), (10000, 91), (1024, 1)] {
            assert!(plan(free, percent).is_err());
        }
    }
}
