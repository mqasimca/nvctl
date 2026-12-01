//! Mock implementations for testing
//!
//! Provides mock GPU device and manager for unit testing without real hardware.

use crate::domain::{
    AcousticLimits, ClockSpeed, ClockType, CoolerTarget, DecoderUtilization, EccErrors, EccMode,
    EncoderUtilization, FanPolicy, FanSpeed, GpuInfo, MemoryInfo, PcieGeneration, PcieLinkStatus,
    PcieLinkWidth, PcieMetrics, PcieReplayCounter, PcieThroughput, PerformanceState,
    PowerConstraints, PowerLimit, ProcessList, Temperature, ThermalThresholds, ThrottleReasons,
    Utilization,
};
use crate::error::NvmlError;
use crate::nvml::{GpuDevice, GpuManager};

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// Mock GPU device for testing
#[derive(Debug, Clone)]
pub struct MockDevice {
    index: u32,
    name: String,
    uuid: String,
    #[cfg(test)]
    pub(crate) setter_calls: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    pub(crate) fail_next_power_constraints: Arc<AtomicBool>,
    fail_uuid_reads: Arc<AtomicBool>,
    temperature: Arc<RwLock<Temperature>>,
    fan_speeds: Arc<Mutex<HashMap<u32, FanSpeed>>>,
    fan_policies: Arc<Mutex<HashMap<u32, FanPolicy>>>,
    fan_count: u32,
    power_limit: Arc<Mutex<PowerLimit>>,
    power_constraints: PowerConstraints,
    power_usage: PowerLimit,
    thermal_thresholds: ThermalThresholds,
    acoustic_limits: Arc<RwLock<AcousticLimits>>,
}

impl MockDevice {
    /// Create a new mock device with default values
    pub fn new(index: u32) -> Self {
        let default_speed = FanSpeed::from_percentage_clamped(50);
        let mut fan_speeds = HashMap::new();
        let mut fan_policies = HashMap::new();
        fan_speeds.insert(0, default_speed);
        fan_speeds.insert(1, default_speed);
        fan_policies.insert(0, FanPolicy::Auto);
        fan_policies.insert(1, FanPolicy::Auto);

        Self {
            index,
            name: format!("Mock GPU {}", index),
            uuid: format!("GPU-MOCK-{:04}", index),
            #[cfg(test)]
            setter_calls: Default::default(),
            #[cfg(test)]
            fail_next_power_constraints: Default::default(),
            fail_uuid_reads: Arc::new(AtomicBool::new(false)),
            temperature: Arc::new(RwLock::new(Temperature::new(45))),
            fan_speeds: Arc::new(Mutex::new(fan_speeds)),
            fan_policies: Arc::new(Mutex::new(fan_policies)),
            fan_count: 2,
            power_limit: Arc::new(Mutex::new(PowerLimit::from_watts(300))),
            power_constraints: PowerConstraints::new(
                PowerLimit::from_watts(100),
                PowerLimit::from_watts(400),
                PowerLimit::from_watts(300),
            ),
            power_usage: PowerLimit::from_watts(150),
            thermal_thresholds: ThermalThresholds::new(
                Some(Temperature::new(100)),
                Some(Temperature::new(95)),
                Some(Temperature::new(83)),
            ),
            acoustic_limits: Arc::new(RwLock::new(AcousticLimits::new(
                Some(Temperature::new(80)),
                Some(Temperature::new(60)),
                Some(Temperature::new(90)),
            ))),
        }
    }

    /// Set the mock temperature
    pub fn set_temperature(&self, temp: Temperature) {
        *self.temperature.write().unwrap() = temp;
    }

    #[cfg(test)]
    pub(crate) fn remove_fan_reading(&self, fan_index: u32) {
        self.fan_speeds.lock().unwrap().remove(&fan_index);
    }

    /// Configure UUID reads to fail, for exercising downstream error paths.
    pub fn fail_uuid_reads(&self, fail: bool) {
        self.fail_uuid_reads.store(fail, Ordering::Relaxed);
    }

    /// Builder: set name
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Builder: set UUID
    pub fn with_uuid(mut self, uuid: impl Into<String>) -> Self {
        self.uuid = uuid.into();
        self
    }

    /// Builder: set fan count
    pub fn with_fan_count(mut self, count: u32) -> Self {
        self.fan_count = count;
        let default_speed = FanSpeed::from_percentage_clamped(50);
        let mut fan_speeds = self.fan_speeds.lock().unwrap();
        let mut fan_policies = self.fan_policies.lock().unwrap();
        fan_speeds.retain(|fan_index, _| *fan_index < count);
        fan_policies.retain(|fan_index, _| *fan_index < count);
        for fan_index in 0..count {
            fan_speeds.entry(fan_index).or_insert(default_speed);
            fan_policies.entry(fan_index).or_insert(FanPolicy::Auto);
        }
        drop(fan_speeds);
        drop(fan_policies);
        self
    }

    /// Builder: set power constraints
    pub fn with_power_constraints(mut self, constraints: PowerConstraints) -> Self {
        self.power_constraints = constraints;
        self
    }
}

impl GpuDevice for MockDevice {
    fn info(&self) -> Result<GpuInfo, NvmlError> {
        Ok(
            GpuInfo::new(self.index, self.name.clone(), self.uuid.clone())
                .with_fan_count(self.fan_count),
        )
    }

    fn name(&self) -> Result<String, NvmlError> {
        Ok(self.name.clone())
    }

    fn uuid(&self) -> Result<String, NvmlError> {
        if self.fail_uuid_reads.load(Ordering::Relaxed) {
            return Err(NvmlError::GpuLost);
        }
        Ok(self.uuid.clone())
    }

    fn index(&self) -> u32 {
        self.index
    }

    fn temperature(&self) -> Result<Temperature, NvmlError> {
        Ok(*self.temperature.read().unwrap())
    }

    fn thermal_thresholds(&self) -> Result<ThermalThresholds, NvmlError> {
        Ok(self.thermal_thresholds)
    }

    fn acoustic_limits(&self) -> Result<AcousticLimits, NvmlError> {
        Ok(*self.acoustic_limits.read().unwrap())
    }

    fn set_acoustic_limit(&mut self, temp: Temperature) -> Result<(), NvmlError> {
        #[cfg(test)]
        self.setter_calls.fetch_add(1, Ordering::Relaxed);
        let mut limits = self.acoustic_limits.write().unwrap();
        if !limits.is_valid(temp) {
            return Err(NvmlError::InvalidArgument(format!(
                "Temperature {} outside valid range",
                temp
            )));
        }
        limits.current = Some(temp);
        Ok(())
    }

    fn fan_count(&self) -> Result<u32, NvmlError> {
        Ok(self.fan_count)
    }

    fn fan_speed(&self, fan_idx: u32) -> Result<FanSpeed, NvmlError> {
        self.fan_speeds
            .lock()
            .unwrap()
            .get(&fan_idx)
            .copied()
            .ok_or_else(|| NvmlError::InvalidArgument(format!("Fan {} not found", fan_idx)))
    }

    fn set_fan_speed(&mut self, fan_idx: u32, speed: FanSpeed) -> Result<(), NvmlError> {
        #[cfg(test)]
        self.setter_calls.fetch_add(1, Ordering::Relaxed);
        if fan_idx >= self.fan_count {
            return Err(NvmlError::InvalidArgument(format!(
                "Fan {} not found (count: {})",
                fan_idx, self.fan_count
            )));
        }
        self.fan_speeds.lock().unwrap().insert(fan_idx, speed);
        // nvmlDeviceSetFanSpeed_v2 implicitly changes the fan policy to manual.
        self.fan_policies
            .lock()
            .unwrap()
            .insert(fan_idx, FanPolicy::Manual);
        Ok(())
    }

    fn fan_policy(&self, fan_idx: u32) -> Result<FanPolicy, NvmlError> {
        self.fan_policies
            .lock()
            .unwrap()
            .get(&fan_idx)
            .copied()
            .ok_or_else(|| NvmlError::InvalidArgument(format!("Fan {} not found", fan_idx)))
    }

    fn set_fan_policy(&mut self, fan_idx: u32, policy: FanPolicy) -> Result<(), NvmlError> {
        #[cfg(test)]
        self.setter_calls.fetch_add(1, Ordering::Relaxed);
        if fan_idx >= self.fan_count {
            return Err(NvmlError::InvalidArgument(format!(
                "Fan {} not found (count: {})",
                fan_idx, self.fan_count
            )));
        }
        self.fan_policies.lock().unwrap().insert(fan_idx, policy);
        Ok(())
    }

    fn cooler_target(&self, fan_idx: u32) -> Result<CoolerTarget, NvmlError> {
        if fan_idx >= self.fan_count {
            return Err(NvmlError::InvalidArgument(format!(
                "Fan {} not found (count: {})",
                fan_idx, self.fan_count
            )));
        }
        // Mock implementation: assign targets based on fan index
        // This simulates a typical 4-fan GPU layout
        match fan_idx {
            0 => Ok(CoolerTarget::Gpu),         // Center fan, cools GPU
            1 => Ok(CoolerTarget::Memory),      // Side fan, cools memory
            2 => Ok(CoolerTarget::Memory),      // Side fan, cools memory
            3 => Ok(CoolerTarget::PowerSupply), // Back fan, cools VRM
            _ => Ok(CoolerTarget::All),         // Default for unknown
        }
    }

    fn power_limit(&self) -> Result<PowerLimit, NvmlError> {
        Ok(*self.power_limit.lock().unwrap())
    }

    fn power_constraints(&self) -> Result<PowerConstraints, NvmlError> {
        #[cfg(test)]
        if self
            .fail_next_power_constraints
            .swap(false, Ordering::Relaxed)
        {
            return Err(NvmlError::GpuLost);
        }
        Ok(self.power_constraints)
    }

    fn set_power_limit(&mut self, limit: PowerLimit) -> Result<(), NvmlError> {
        #[cfg(test)]
        self.setter_calls.fetch_add(1, Ordering::Relaxed);
        if !self.power_constraints.contains(&limit) {
            return Err(NvmlError::InvalidArgument(format!(
                "Power limit {} out of range",
                limit
            )));
        }
        *self.power_limit.lock().unwrap() = limit;
        Ok(())
    }

    fn power_usage(&self) -> Result<PowerLimit, NvmlError> {
        Ok(self.power_usage)
    }

    fn clock_speed(&self, clock_type: ClockType) -> Result<ClockSpeed, NvmlError> {
        // Return mock clock speeds
        let mhz = match clock_type {
            ClockType::Graphics | ClockType::SM => 1500,
            ClockType::Memory => 10000,
            ClockType::Video => 1200,
        };
        Ok(ClockSpeed::new(mhz))
    }

    fn utilization(&self) -> Result<Utilization, NvmlError> {
        // Return mock utilization (30% GPU, 20% memory)
        Ok(Utilization::new(30, 20))
    }

    fn memory_info(&self) -> Result<MemoryInfo, NvmlError> {
        // Return mock memory info (8GB total, 2GB used)
        Ok(MemoryInfo::new(
            8 * 1024 * 1024 * 1024, // 8 GB total
            2 * 1024 * 1024 * 1024, // 2 GB used
            6 * 1024 * 1024 * 1024, // 6 GB free
        ))
    }

    fn performance_state(&self) -> Result<PerformanceState, NvmlError> {
        // Return P2 (balanced)
        Ok(PerformanceState::P2)
    }

    fn throttle_reasons(&self) -> Result<ThrottleReasons, NvmlError> {
        // Return no throttling
        Ok(ThrottleReasons::default())
    }

    fn memory_temperature(&self) -> Result<Option<Temperature>, NvmlError> {
        // Mock devices don't have separate memory temperature
        Ok(None)
    }

    fn encoder_utilization(&self) -> Result<Option<EncoderUtilization>, NvmlError> {
        // Return mock encoder utilization (25%)
        Ok(Some(EncoderUtilization::new(25, 1000)))
    }

    fn decoder_utilization(&self) -> Result<Option<DecoderUtilization>, NvmlError> {
        // Return mock decoder utilization (15%)
        Ok(Some(DecoderUtilization::new(15, 1000)))
    }

    fn ecc_mode(&self) -> Result<Option<EccMode>, NvmlError> {
        // Mock devices don't support ECC
        Ok(None)
    }

    fn ecc_errors(&self) -> Result<Option<EccErrors>, NvmlError> {
        // Mock devices don't support ECC
        Ok(None)
    }

    fn pcie_metrics(&self) -> Result<PcieMetrics, NvmlError> {
        // Return mock PCIe metrics (Gen4 x16)
        let link_status = PcieLinkStatus::new(
            PcieGeneration::Gen4,
            PcieGeneration::Gen4,
            PcieLinkWidth::X16,
            PcieLinkWidth::X16,
        );

        // Mock throughput: 5 GB/s TX, 3 GB/s RX
        let throughput = PcieThroughput::new(5_000_000_000, 3_000_000_000);

        // No errors
        let replay_counter = PcieReplayCounter::new(0);

        Ok(PcieMetrics::new(link_status, throughput, replay_counter))
    }

    fn running_processes(&self) -> Result<ProcessList, NvmlError> {
        // Return empty process list for mock device
        Ok(ProcessList::default())
    }
}

/// Mock GPU manager for testing
pub struct MockManager {
    devices: Vec<MockDevice>,
    driver_version: String,
    nvml_version: String,
}

impl MockManager {
    /// Create a new mock manager with the specified number of devices
    pub fn new(device_count: u32) -> Self {
        let devices = (0..device_count).map(MockDevice::new).collect();

        Self {
            devices,
            driver_version: "535.154.05".to_string(),
            nvml_version: "12.535.154.05".to_string(),
        }
    }

    /// Create a mock manager with custom devices
    pub fn with_devices(devices: Vec<MockDevice>) -> Self {
        Self {
            devices,
            driver_version: "535.154.05".to_string(),
            nvml_version: "12.535.154.05".to_string(),
        }
    }
}

impl GpuManager for MockManager {
    type Device<'manager> = MockDevice;

    fn device_count(&self) -> Result<u32, NvmlError> {
        Ok(self.devices.len() as u32)
    }

    fn device_by_index(&self, index: u32) -> Result<Self::Device<'_>, NvmlError> {
        self.devices
            .get(index as usize)
            .cloned()
            .ok_or(NvmlError::DeviceNotFound(index))
    }

    fn device_by_uuid(&self, uuid: &str) -> Result<Self::Device<'_>, NvmlError> {
        for d in &self.devices {
            if d.uuid == uuid {
                return Ok(d.clone());
            }
        }
        Err(NvmlError::DeviceNotFoundByUuid(uuid.to_string()))
    }

    fn device_by_name(&self, name: &str) -> Result<Self::Device<'_>, NvmlError> {
        let name_lower = name.to_lowercase();
        for d in &self.devices {
            if d.name.to_lowercase().contains(&name_lower) {
                return Ok(d.clone());
            }
        }
        Err(NvmlError::Unknown(format!(
            "No GPU found matching: {}",
            name
        )))
    }

    fn driver_version(&self) -> Result<String, NvmlError> {
        Ok(self.driver_version.clone())
    }

    fn nvml_version(&self) -> Result<String, NvmlError> {
        Ok(self.nvml_version.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_watts_can_cross_an_alert_threshold() {
        use crate::alerts::{AlertManager, AlertRule, AlertSeverity, Condition, MetricType};
        let mut device = MockDevice::new(0);
        device.power_usage = PowerLimit::from_milliwatts(150_625);
        let mut manager = AlertManager::default();
        manager.add_rule(AlertRule::new(
            "power".into(),
            "power".into(),
            MetricType::PowerUsage,
            Condition::GreaterThan(150.5),
            AlertSeverity::Warning,
        ));
        let fired = manager.evaluate(&device, 0).unwrap();
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].current_value, 150.625);
    }

    #[test]
    fn test_mock_device_creation() {
        let device = MockDevice::new(0);
        assert_eq!(device.index(), 0);
        assert_eq!(device.fan_count().unwrap(), 2);
    }

    #[test]
    fn fan_count_builder_keeps_mock_fan_state_consistent() {
        let device = MockDevice::new(0).with_fan_count(4);
        for fan_index in 0..4 {
            assert!(device.fan_speed(fan_index).is_ok());
            assert!(device.fan_policy(fan_index).is_ok());
            assert!(device.cooler_target(fan_index).is_ok());
        }
        assert!(device.fan_speed(4).is_err());
        assert!(device.cooler_target(4).is_err());
    }

    #[test]
    fn test_mock_device_temperature() {
        let device = MockDevice::new(0);
        assert_eq!(device.temperature().unwrap().as_celsius(), 45);

        device.set_temperature(Temperature::new(75));
        assert_eq!(device.temperature().unwrap().as_celsius(), 75);
    }

    #[test]
    fn test_mock_device_fan_speed() {
        let mut device = MockDevice::new(0);

        let initial = device.fan_speed(0).unwrap();
        assert_eq!(initial.as_percentage(), 50);

        let new_speed = FanSpeed::new(80).unwrap();
        device.set_fan_speed(0, new_speed).unwrap();
        assert_eq!(device.fan_speed(0).unwrap().as_percentage(), 80);
    }

    #[test]
    fn test_mock_device_power_limit() {
        let mut device = MockDevice::new(0);

        let initial = device.power_limit().unwrap();
        assert_eq!(initial.as_watts(), 300);

        let new_limit = PowerLimit::from_watts(350);
        device.set_power_limit(new_limit).unwrap();
        assert_eq!(device.power_limit().unwrap().as_watts(), 350);
    }

    #[test]
    fn test_mock_device_power_limit_out_of_range() {
        let mut device = MockDevice::new(0);

        let invalid = PowerLimit::from_watts(500);
        assert!(device.set_power_limit(invalid).is_err());
    }

    #[test]
    fn test_mock_manager_device_count() {
        let manager = MockManager::new(2);
        assert_eq!(manager.device_count().unwrap(), 2);
    }

    #[test]
    fn test_mock_manager_device_by_index() {
        let manager = MockManager::new(2);
        let device = manager.device_by_index(0).unwrap();
        assert_eq!(device.index(), 0);

        let device = manager.device_by_index(1).unwrap();
        assert_eq!(device.index(), 1);

        assert!(manager.device_by_index(5).is_err());
    }

    #[test]
    fn test_mock_manager_device_by_uuid() {
        let manager = MockManager::new(2);
        let device = manager.device_by_uuid("GPU-MOCK-0000").unwrap();
        assert_eq!(device.index(), 0);

        assert!(manager.device_by_uuid("GPU-INVALID").is_err());
    }

    #[test]
    fn manager_handles_share_device_state() {
        let manager = MockManager::new(1);
        let mut first_handle = manager.device_by_index(0).unwrap();
        first_handle
            .set_power_limit(PowerLimit::from_watts(250))
            .unwrap();
        first_handle
            .set_fan_speed(0, FanSpeed::new(70).unwrap())
            .unwrap();

        let second_handle = manager.device_by_index(0).unwrap();
        assert_eq!(
            second_handle.power_limit().unwrap(),
            PowerLimit::from_watts(250)
        );
        assert_eq!(second_handle.fan_speed(0).unwrap().as_percentage(), 70);
    }
}
