//! Read-only measurements shared by the dashboard and CLI stream.
use crate::domain::{FanSpeed, PowerLimit, Temperature, Utilization};
use crate::error::NvmlError;
use crate::nvml::GpuDevice;

pub struct Telemetry {
    pub temperature: Temperature,
    pub power_usage: PowerLimit,
    pub utilization: Utilization,
    pub fan_speeds: Vec<FanSpeed>,
}

impl Telemetry {
    pub fn read(device: &impl GpuDevice) -> Result<Self, NvmlError> {
        Ok(Self {
            temperature: device.temperature()?,
            power_usage: device.power_usage()?,
            utilization: device.utilization()?,
            fan_speeds: (0..device.fan_count()?)
                .map(|index| device.fan_speed(index))
                .collect::<Result<_, _>>()?,
        })
    }
}
