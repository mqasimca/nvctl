//! Stream critical Xid events from the selected GPUs.

use super::runtime::install_shutdown_handler;
use super::selection::{select_gpu_uuids, GpuSelector};
use crate::cli::args::OutputFormat;
use crate::error::{NvmlError, Result};
use crate::nvml::{NvmlDevice, NvmlManager};
use chrono::Utc;
use nvml_wrapper::{
    bitmasks::event::EventTypes, enums::event::XidError, error::NvmlError as DriverError,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Serialize)]
struct Fault<'a> {
    timestamp: chrono::DateTime<Utc>,
    gpu_uuid: &'a str,
    xid: u64,
}

fn stream<'a>(
    running: &AtomicBool,
    mut next: impl FnMut() -> Result<Option<(&'a str, XidError)>>,
    format: OutputFormat,
    out: &mut impl Write,
) -> Result<()> {
    while running.load(Ordering::Relaxed) {
        let Some((gpu_uuid, code)) = next()? else {
            continue;
        };
        let event = Fault {
            timestamp: Utc::now(),
            gpu_uuid,
            xid: match code {
                XidError::Unknown => 999,
                XidError::Value(n) => n,
            },
        };
        match format {
            OutputFormat::Json => {
                serde_json::to_writer(&mut *out, &event).map_err(io::Error::from)?;
                writeln!(out)?;
            }
            _ => writeln!(
                out,
                "{}  {}  Xid {}",
                event.timestamp.to_rfc3339(),
                gpu_uuid,
                event.xid
            )?,
        }
        out.flush()?;
    }
    Ok(())
}

pub fn run_events(format: OutputFormat, selector: &GpuSelector) -> Result<()> {
    let manager = NvmlManager::new()?;
    let targets = select_gpu_uuids(&manager, selector)?;
    let running = install_shutdown_handler()?;
    let nvml = manager.nvml();
    let mut set = nvml.create_event_set().map_err(NvmlDevice::convert_error)?;
    let mut uuids = HashMap::new();
    for uuid in targets {
        let device = nvml
            .device_by_uuid(uuid.as_str())
            .map_err(NvmlDevice::convert_error)?;
        let critical = EventTypes::CRITICAL_XID_ERROR;
        match device.supported_event_types() {
            Ok(types) if types.contains(critical) => {}
            Ok(_) | Err(DriverError::NotSupported) => {
                log::warn!("{uuid} does not support Xid events");
                continue;
            }
            Err(e) => return Err(NvmlDevice::convert_error(e).into()),
        }
        set = device
            .register_events(critical, set)
            .map_err(|e| NvmlDevice::convert_error(e.error))?;
        // SAFETY: compare opaque handles only, while the same NVML instance
        // is alive. Looking up a UUID after a GPU fault can itself fail.
        uuids.insert(unsafe { device.handle() }, uuid);
    }
    if uuids.is_empty() {
        return Err(NvmlError::NotSupported("No selected GPU supports Xid events".into()).into());
    }
    let result = stream(
        &running,
        || match set.wait(250) {
            Ok(event) => {
                let Some(code) = event.event_data else {
                    return Ok(None);
                };
                // SAFETY: same opaque identity as at registration; never dereferenced.
                let uuid = uuids
                    .get(&unsafe { event.device.handle() })
                    .ok_or_else(|| NvmlError::Unknown("Event from unregistered GPU".into()))?;
                Ok(Some((uuid.as_str(), code)))
            }
            Err(DriverError::Timeout) => Ok(None),
            Err(e) => Err(NvmlDevice::convert_error(e).into()),
        },
        format,
        &mut io::stdout().lock(),
    );
    match result {
        Err(crate::error::AppError::Io(e)) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeouts_are_silent_and_each_fault_is_flushed_as_a_record() {
        for format in [
            OutputFormat::Json,
            OutputFormat::Table,
            OutputFormat::Compact,
        ] {
            let running = AtomicBool::new(true);
            let mut events = [
                None,
                Some(("GPU-A", XidError::Value(79))),
                Some(("GPU-B", XidError::Unknown)),
            ]
            .into_iter();
            let mut out = vec![];
            stream(
                &running,
                || {
                    if let Some(event) = events.next() {
                        return Ok(event);
                    }
                    running.store(false, Ordering::Relaxed);
                    Ok(None)
                },
                format,
                &mut out,
            )
            .unwrap();
            let output = String::from_utf8(out).unwrap();
            assert_eq!(output.lines().count(), 2);
            for (line, (uuid, xid)) in output.lines().zip([("GPU-A", 79), ("GPU-B", 999)]) {
                if matches!(format, OutputFormat::Json) {
                    let row: serde_json::Value = serde_json::from_str(line).unwrap();
                    assert_eq!(row["gpu_uuid"], uuid);
                    assert_eq!(row["xid"], xid);
                    chrono::DateTime::parse_from_rfc3339(row["timestamp"].as_str().unwrap())
                        .unwrap();
                } else {
                    assert!(line.ends_with(&format!("{uuid}  Xid {xid}")));
                }
            }
        }
    }

    #[test]
    fn driver_failures_end_the_stream() {
        assert!(matches!(
            stream(
                &AtomicBool::new(true),
                || Err(NvmlError::GpuLost.into()),
                OutputFormat::Json,
                &mut Vec::new()
            ),
            Err(crate::error::AppError::Nvml(NvmlError::GpuLost))
        ));
    }
}
