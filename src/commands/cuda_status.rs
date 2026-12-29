//! Shared compatibility check for CLI and GUI discovery.
use super::selection::{select_devices, GpuSelector};
use crate::{
    cli::args::OutputFormat,
    nvml::{GpuDevice, NvmlManager},
    Result,
};

#[derive(Clone, Debug, Default)]
pub struct Compatibility {
    pub available: bool,
    pub detail: String,
}

impl Compatibility {
    pub fn detect(uuid: &str) -> Self {
        #[cfg(feature = "cuda")]
        match nvctl_cuda::compatibility(uuid) {
            Ok(detail) => Self {
                available: true,
                detail,
            },
            Err(error) => Self {
                available: false,
                detail: error.to_string(),
            },
        }
        #[cfg(not(feature = "cuda"))]
        {
            let _ = uuid;
            Self {
                available: false,
                detail: "Standard build. Install the CUDA edition to run GPU workloads.".into(),
            }
        }
    }
}

pub fn run(format: OutputFormat, selector: &GpuSelector) -> Result<()> {
    let manager = NvmlManager::new()?;
    let mut rows = Vec::new();
    for device in select_devices(&manager, selector)? {
        let uuid = device.uuid()?;
        let status = Compatibility::detect(&uuid);
        if matches!(format, OutputFormat::Json) {
            rows.push(serde_json::json!({
                "index": device.index(), "gpu_uuid": uuid, "cuda_build": cfg!(feature = "cuda"),
                "available": status.available, "detail": status.detail
            }));
        } else {
            let label = if status.available {
                "compatible"
            } else {
                "unavailable"
            };
            println!(
                "[{}] {uuid} • CUDA {label} • {}",
                device.index(),
                status.detail
            );
        }
    }
    if matches!(format, OutputFormat::Json) {
        println!("{}", serde_json::Value::Array(rows));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_device_cannot_start_a_workload() {
        let status = Compatibility::detect("GPU-not-a-uuid");
        assert!(!status.available);
        assert!(!status.detail.is_empty());
        #[cfg(not(feature = "cuda"))]
        assert!(status.detail.contains("Standard build"));
    }
}
