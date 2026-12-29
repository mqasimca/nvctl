//! Application state definitions
//!
//! Contains all state types for the nvctl-gui application.

#![allow(dead_code)]

use crate::message::{GpuStateSnapshot, View};
use crate::services::Profile;
use nvctl::domain::{
    ClockSpeed, FanCurve, FanPolicy, FanSpeed, GpuInfo, MemoryInfo, PerformanceState,
    PowerConstraints, PowerLimit, Temperature, ThermalThresholds, Utilization,
};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Maximum history length for metrics (5 minutes at 1Hz)
const MAX_HISTORY_LEN: usize = 300;

/// Main application state
#[derive(Debug)]
pub struct AppState {
    #[cfg(feature = "cuda")]
    pub optimization: crate::views::optimization::Optimization,
    #[cfg(feature = "cuda")]
    pub benchmarks: crate::views::benchmark::Benchmarks,
    /// Current view
    pub current_view: View,

    /// Whether sidebar is expanded
    pub sidebar_expanded: bool,

    /// All detected GPUs
    pub gpus: Vec<GpuState>,

    /// Currently selected GPU index
    pub selected_gpu: usize,

    /// Whether GPUs are linked (apply settings to all)
    pub linked_gpus: bool,

    /// Current notification/error message
    pub notification: Option<Notification>,

    /// Recent notifications, retained so consequential feedback is not lost
    /// when a later telemetry or control message arrives.
    pub notification_history: VecDeque<Notification>,

    /// A hardware-changing action awaiting explicit user confirmation.
    pub pending_confirmation: Option<Confirmation>,

    /// Internal one-shot marker preventing a confirmed action from reopening
    /// its confirmation dialog while it is dispatched.
    pub confirmed_action: Option<PendingAction>,

    /// Fan curves being edited (one per fan on current GPU)
    pub editing_curves: Vec<Option<FanCurve>>,

    /// Whether curve control is enabled per fan
    pub curve_control_enabled: Vec<bool>,

    /// Currently selected fan for curve editing
    pub selected_curve_fan: usize,

    /// Power limit edited in the UI but not yet applied to hardware
    pub pending_power_limit: Option<PowerLimit>,

    /// Per-GPU editor state, keyed by the stable GPU UUID
    gpu_editor_states: HashMap<String, GpuEditorState>,

    /// Available profiles
    pub profiles: Vec<Profile>,

    /// Currently active profile name
    pub active_profile: Option<String>,

    /// New profile name input
    pub new_profile_name: String,

    /// Profile pending deletion (for confirmation dialog)
    pub pending_delete_profile: Option<String>,

    /// Profile being edited (original name)
    pub editing_profile: Option<String>,

    /// New name for profile being edited
    pub edit_profile_name: String,
}

/// A user-visible description of a destructive or multi-device action.
#[derive(Debug, Clone)]
pub struct Confirmation {
    pub action: PendingAction,
    pub title: String,
    pub description: String,
}

/// Actions that must be confirmed before they are performed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingAction {
    #[cfg(feature = "cuda")]
    Optimization(crate::views::optimization::Operation),
    PowerLimit,
    FanCurve,
    Profile(String),
}

#[derive(Debug, Clone, Default)]
struct GpuEditorState {
    editing_curves: Vec<Option<FanCurve>>,
    curve_control_enabled: Vec<bool>,
    selected_curve_fan: usize,
    pending_power_limit: Option<PowerLimit>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            #[cfg(feature = "cuda")]
            benchmarks: Default::default(),
            #[cfg(feature = "cuda")]
            optimization: Default::default(),
            current_view: View::Dashboard,
            sidebar_expanded: true,
            gpus: Vec::new(),
            selected_gpu: 0,
            linked_gpus: false,
            notification: None,
            notification_history: VecDeque::new(),
            pending_confirmation: None,
            confirmed_action: None,
            editing_curves: Vec::new(),
            curve_control_enabled: Vec::new(),
            selected_curve_fan: 0,
            pending_power_limit: None,
            gpu_editor_states: HashMap::new(),
            profiles: Vec::new(),
            active_profile: None,
            new_profile_name: String::new(),
            pending_delete_profile: None,
            editing_profile: None,
            edit_profile_name: String::new(),
        }
    }
}

impl AppState {
    /// Create a new application state
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the currently selected GPU, if any
    pub fn current_gpu(&self) -> Option<&GpuState> {
        self.gpus.get(self.selected_gpu)
    }

    /// Get mutable reference to the currently selected GPU
    pub fn current_gpu_mut(&mut self) -> Option<&mut GpuState> {
        self.gpus.get_mut(self.selected_gpu)
    }

    /// Update GPU state from a snapshot
    pub fn update_gpu(&mut self, snapshot: GpuStateSnapshot) {
        let fan_count = snapshot.fan_speeds.len();
        if let Some(position) = self.gpus.iter().position(|gpu| gpu.index == snapshot.index) {
            let gpu = &mut self.gpus[position];
            gpu.update_from_snapshot(snapshot);
            if position == self.selected_gpu {
                self.init_curves_for_gpu(fan_count);
            }
        }
    }

    /// Update a physical GPU by UUID, including a changed NVML index.
    pub fn update_gpu_by_uuid(&mut self, gpu_uuid: &str, snapshot: GpuStateSnapshot) {
        let fan_count = snapshot.fan_speeds.len();
        if let Some(position) = self.gpus.iter().position(|gpu| gpu.info.uuid == gpu_uuid) {
            let gpu = &mut self.gpus[position];
            gpu.index = snapshot.index;
            gpu.info.index = snapshot.index;
            gpu.info.name.clone_from(&snapshot.name);
            gpu.update_from_snapshot(snapshot);
            if position == self.selected_gpu {
                self.init_curves_for_gpu(fan_count);
            }
        }
    }

    /// Set a notification
    pub fn set_notification(&mut self, notification: Notification) {
        const MAX_NOTIFICATION_HISTORY: usize = 12;
        self.notification_history.push_back(notification.clone());
        if self.notification_history.len() > MAX_NOTIFICATION_HISTORY {
            self.notification_history.pop_front();
        }
        self.notification = Some(notification);
    }

    /// Clear the current notification
    pub fn clear_notification(&mut self) {
        self.notification = None;
    }

    /// Describe an action before the user commits it to hardware.
    pub fn request_confirmation(
        &mut self,
        action: PendingAction,
        title: impl Into<String>,
        description: impl Into<String>,
    ) {
        self.pending_confirmation = Some(Confirmation {
            action,
            title: title.into(),
            description: description.into(),
        });
    }

    /// Remove and return the action the user has confirmed.
    pub fn take_pending_confirmation(&mut self) -> Option<Confirmation> {
        self.pending_confirmation.take()
    }

    /// Cancel the currently described action.
    pub fn cancel_pending_confirmation(&mut self) {
        self.pending_confirmation = None;
    }

    /// Get the editing curve for a specific fan, or the stored curve
    #[allow(dead_code)]
    pub fn get_active_curve(&self, fan_idx: usize) -> Option<&FanCurve> {
        self.editing_curves
            .get(fan_idx)
            .and_then(|c| c.as_ref())
            .or_else(|| {
                self.current_gpu()
                    .and_then(|gpu| gpu.fan_curves.get(fan_idx))
            })
    }

    /// Get the curve for the currently selected fan
    pub fn get_selected_curve(&self) -> Option<FanCurve> {
        self.editing_curves
            .get(self.selected_curve_fan)
            .and_then(|c| c.clone())
            .or_else(|| {
                self.current_gpu()
                    .and_then(|gpu| gpu.fan_curves.get(self.selected_curve_fan).cloned())
            })
    }

    /// Check if curve control is enabled for a specific fan
    pub fn is_curve_enabled(&self, fan_idx: usize) -> bool {
        self.curve_control_enabled
            .get(fan_idx)
            .copied()
            .unwrap_or(false)
    }

    /// Initialize curves for current GPU's fan count
    pub fn init_curves_for_gpu(&mut self, fan_count: usize) {
        self.editing_curves.resize(fan_count, None);
        self.curve_control_enabled.resize(fan_count, false);
        if self.selected_curve_fan >= fan_count {
            self.selected_curve_fan = 0;
        }
    }

    /// Save the current editor buffers and switch to another detected GPU.
    pub fn select_gpu(&mut self, index: usize) {
        if index >= self.gpus.len() || index == self.selected_gpu {
            return;
        }

        self.save_current_gpu_editor();
        self.selected_gpu = index;
        self.load_current_gpu_editor();
    }

    /// Replace the discovered GPU list without losing the selected physical GPU.
    pub fn replace_gpus_preserving_selection(&mut self, mut gpus: Vec<GpuState>) {
        let selected_uuid = self.current_gpu().map(|gpu| gpu.info.uuid.clone());
        self.save_current_gpu_editor();
        for gpu in &mut gpus {
            if let Some(old) = self
                .gpus
                .iter_mut()
                .find(|old| old.info.uuid == gpu.info.uuid)
            {
                if old.last_update > gpu.last_update && !old.sample_times.is_empty() {
                    // Polls refresh telemetry, while discovery also refreshes device capabilities.
                    old.power_constraints = gpu.power_constraints;
                    old.thresholds = gpu.thresholds;
                    old.cuda.clone_from(&gpu.cuda);
                    std::mem::swap(&mut gpu.info, &mut old.info);
                    old.info.index = old.index;
                    old.info.fan_count = old.fan_speeds.len() as u32;
                    old.info.name.clone_from(&gpu.info.name);
                    std::mem::swap(gpu, old);
                    continue;
                }
                let has_new_sample = !gpu.sample_times.is_empty();
                std::mem::swap(&mut gpu.sample_times, &mut old.sample_times);
                std::mem::swap(&mut gpu.temp_history, &mut old.temp_history);
                std::mem::swap(&mut gpu.power_history, &mut old.power_history);
                std::mem::swap(&mut gpu.gpu_util_history, &mut old.gpu_util_history);
                if has_new_sample {
                    gpu.record_sample();
                }
            }
        }
        self.gpus = gpus;
        self.selected_gpu = selected_uuid
            .as_deref()
            .and_then(|uuid| self.gpus.iter().position(|gpu| gpu.info.uuid == uuid))
            .unwrap_or(0);
        self.load_current_gpu_editor();
    }

    /// Reinitialize the visible editor after GPU discovery changes.
    pub fn refresh_current_gpu_editor(&mut self) {
        self.load_current_gpu_editor();
    }

    /// Update one GPU's persisted editor curve, including the visible buffers when selected.
    pub fn set_gpu_editor_curve(
        &mut self,
        gpu_uuid: &str,
        fan_count: usize,
        fan_index: usize,
        curve: FanCurve,
        enabled: bool,
    ) {
        if fan_index >= fan_count {
            return;
        }

        let editor = self
            .gpu_editor_states
            .entry(gpu_uuid.to_owned())
            .or_default();
        editor.editing_curves.resize(fan_count, None);
        editor.curve_control_enabled.resize(fan_count, false);
        editor.editing_curves[fan_index] = Some(curve.clone());
        editor.curve_control_enabled[fan_index] = enabled;

        if self
            .current_gpu()
            .is_some_and(|gpu| gpu.info.uuid == gpu_uuid)
        {
            self.init_curves_for_gpu(fan_count);
            self.editing_curves[fan_index] = Some(curve);
            self.curve_control_enabled[fan_index] = enabled;
        }
    }

    /// Set or clear a GPU's unapplied power limit editor value.
    pub fn set_gpu_pending_power(&mut self, gpu_uuid: &str, limit: Option<PowerLimit>) {
        self.gpu_editor_states
            .entry(gpu_uuid.to_owned())
            .or_default()
            .pending_power_limit = limit;
        if self
            .current_gpu()
            .is_some_and(|gpu| gpu.info.uuid == gpu_uuid)
        {
            self.pending_power_limit = limit;
        }
    }

    pub fn save_current_gpu_editor(&mut self) {
        let Some(gpu_uuid) = self.current_gpu().map(|gpu| gpu.info.uuid.clone()) else {
            return;
        };

        self.gpu_editor_states.insert(
            gpu_uuid,
            GpuEditorState {
                editing_curves: self.editing_curves.clone(),
                curve_control_enabled: self.curve_control_enabled.clone(),
                selected_curve_fan: self.selected_curve_fan,
                pending_power_limit: self.pending_power_limit,
            },
        );
    }

    fn load_current_gpu_editor(&mut self) {
        let Some((gpu_uuid, fan_count)) = self
            .current_gpu()
            .map(|gpu| (gpu.info.uuid.clone(), gpu.fan_speeds.len()))
        else {
            self.editing_curves.clear();
            self.curve_control_enabled.clear();
            self.selected_curve_fan = 0;
            self.pending_power_limit = None;
            return;
        };

        let editor = self
            .gpu_editor_states
            .get(&gpu_uuid)
            .cloned()
            .unwrap_or_default();
        self.editing_curves = editor.editing_curves;
        self.curve_control_enabled = editor.curve_control_enabled;
        self.selected_curve_fan = editor.selected_curve_fan;
        self.pending_power_limit = editor.pending_power_limit;
        self.init_curves_for_gpu(fan_count);
    }

    /// Get physical GPU UUIDs to apply settings to (respects linked_gpus mode)
    pub fn target_gpu_uuids(&self) -> Vec<String> {
        if self.linked_gpus {
            self.gpus.iter().map(|g| g.info.uuid.clone()).collect()
        } else if let Some(gpu) = self.current_gpu() {
            vec![gpu.info.uuid.clone()]
        } else {
            vec![]
        }
    }

    /// Check if multiple GPUs are available
    pub fn has_multiple_gpus(&self) -> bool {
        self.gpus.len() > 1
    }

    /// Get summary stats across all GPUs
    pub fn all_gpus_summary(&self) -> MultiGpuSummary {
        if self.gpus.is_empty() {
            return MultiGpuSummary::default();
        }

        let temps: Vec<i32> = self
            .gpus
            .iter()
            .map(|g| g.temperature.as_celsius())
            .collect();

        MultiGpuSummary {
            count: self.gpus.len(),
            max_temp: temps.iter().copied().max().unwrap_or(0),
            min_temp: temps.iter().copied().min().unwrap_or(0),
            avg_temp: (temps
                .iter()
                .map(|temperature| i64::from(*temperature))
                .sum::<i64>()
                / temps.len() as i64) as i32,
            total_power: self
                .gpus
                .iter()
                .map(|gpu| gpu.power_usage.as_watts_f64())
                .sum(),
        }
    }
}

/// Summary statistics for multiple GPUs
#[derive(Debug, Clone, Default)]
pub struct MultiGpuSummary {
    /// Number of GPUs
    pub count: usize,
    /// Maximum temperature
    pub max_temp: i32,
    /// Minimum temperature
    pub min_temp: i32,
    /// Average temperature
    pub avg_temp: i32,
    /// Total power usage
    pub total_power: f64,
}

/// State for a single GPU
#[derive(Debug, Clone)]
pub struct GpuState {
    pub cuda: nvctl::commands::cuda_status::Compatibility,
    /// GPU index
    pub index: u32,

    /// GPU information
    pub info: GpuInfo,

    /// Current temperature
    pub temperature: Temperature,

    /// Temperature history
    pub temp_history: MetricsHistory,

    /// Thermal thresholds
    pub thresholds: ThermalThresholds,

    /// Fan speeds (one per fan)
    pub fan_speeds: Vec<FanSpeed>,

    /// Fan policies (one per fan), when the driver exposes them
    pub fan_policies: Vec<Option<FanPolicy>>,

    /// Fan curves (one per fan controller)
    pub fan_curves: Vec<FanCurve>,

    /// Current power usage
    pub power_usage: PowerLimit,

    /// Current power limit
    pub power_limit: PowerLimit,

    /// Power constraints
    pub power_constraints: Option<PowerConstraints>,

    /// Power usage history
    pub power_history: MetricsHistory,

    /// Graphics clock speed
    pub gpu_clock: ClockSpeed,

    /// Memory clock speed
    pub mem_clock: ClockSpeed,

    /// GPU and memory utilization
    pub utilization: Utilization,

    /// GPU utilization history
    pub gpu_util_history: MetricsHistory,

    /// VRAM info (total, used, free)
    pub memory_info: MemoryInfo,

    /// Performance state (P-state)
    pub perf_state: PerformanceState,

    /// Memory temperature (GDDR6X)
    pub memory_temperature: Option<Temperature>,

    /// ECC memory errors
    pub ecc_errors: Option<nvctl::domain::memory::EccErrors>,

    /// PCIe metrics
    pub pcie_metrics: Option<nvctl::domain::pcie::PcieMetrics>,

    /// Encoder utilization
    pub encoder_util: Option<nvctl::domain::performance::EncoderUtilization>,

    /// Decoder utilization
    pub decoder_util: Option<nvctl::domain::performance::DecoderUtilization>,

    /// Overall GPU health score
    pub health_score: Option<nvctl::health::HealthScore>,

    /// Last update timestamp
    pub last_update: Instant,
    pub poll_failed: bool,
    pub sample_times: VecDeque<Instant>,
}

impl GpuState {
    /// Create a new GPU state from info
    pub fn new(info: GpuInfo) -> Self {
        Self {
            cuda: Default::default(),
            index: info.index,
            info,
            temperature: Temperature::new(0),
            temp_history: MetricsHistory::new(),
            thresholds: ThermalThresholds::default(),
            fan_speeds: Vec::new(),
            fan_policies: Vec::new(),
            fan_curves: Vec::new(),
            power_usage: PowerLimit::from_watts(0),
            power_limit: PowerLimit::from_watts(0),
            power_constraints: None,
            power_history: MetricsHistory::new(),
            gpu_clock: ClockSpeed::default(),
            mem_clock: ClockSpeed::default(),
            utilization: Utilization::default(),
            gpu_util_history: MetricsHistory::new(),
            memory_info: MemoryInfo::default(),
            perf_state: PerformanceState::default(),
            memory_temperature: None,
            ecc_errors: None,
            pcie_metrics: None,
            encoder_util: None,
            decoder_util: None,
            health_score: None,
            last_update: Instant::now(),
            poll_failed: false,
            sample_times: VecDeque::new(),
        }
    }

    /// Update state from a snapshot
    pub fn update_from_snapshot(&mut self, snapshot: GpuStateSnapshot) {
        self.temperature = snapshot.temperature;
        self.fan_speeds = snapshot.fan_speeds;
        self.info.fan_count = self.fan_speeds.len() as u32;
        self.fan_policies = snapshot.fan_policies;
        self.power_usage = snapshot.power_usage;
        self.power_limit = snapshot.power_limit;
        self.gpu_clock = snapshot.gpu_clock;
        self.mem_clock = snapshot.mem_clock;
        self.utilization = snapshot.utilization;
        self.memory_info = snapshot.memory_info;
        self.perf_state = snapshot.perf_state;
        self.memory_temperature = snapshot.memory_temperature;
        self.ecc_errors = snapshot.ecc_errors;
        self.pcie_metrics = snapshot.pcie_metrics;
        self.encoder_util = snapshot.encoder_util;
        self.decoder_util = snapshot.decoder_util;
        self.health_score = snapshot.health_score;
        self.last_update = snapshot.timestamp;

        self.poll_failed = false;
        self.record_sample();
    }

    fn record_sample(&mut self) {
        if self.sample_times.len() == MAX_HISTORY_LEN {
            self.sample_times.pop_front();
        }
        self.sample_times.push_back(self.last_update);
        self.temp_history.push(self.temperature.as_celsius() as f32);
        self.power_history
            .push(self.power_usage.as_watts_f64() as f32);
        self.gpu_util_history
            .push(self.utilization.gpu_percent() as f32);
    }

    pub fn stale_age_seconds(&self, now: Instant) -> Option<u64> {
        self.poll_failed
            .then(|| now.saturating_duration_since(self.last_update).as_secs())
    }

    /// Get average fan speed across all fans
    pub fn average_fan_speed(&self) -> Option<u8> {
        if self.fan_speeds.is_empty() {
            return None;
        }

        let sum: u32 = self
            .fan_speeds
            .iter()
            .map(|s| s.as_percentage() as u32)
            .sum();
        Some((sum / self.fan_speeds.len() as u32) as u8)
    }

    /// Check if any fan is in manual mode
    pub fn has_manual_fans(&self) -> bool {
        self.fan_policies.contains(&Some(FanPolicy::Manual))
    }

    /// Get power usage ratio (current / limit)
    pub fn power_ratio(&self) -> f32 {
        if self.power_limit.as_milliwatts() == 0 {
            return 0.0;
        }
        self.power_usage.as_milliwatts() as f32 / self.power_limit.as_milliwatts() as f32
    }
}

/// History buffer for metrics
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct MetricsHistory {
    /// Data points
    data: VecDeque<f32>,

    /// Maximum value seen
    pub max: f32,

    /// Minimum value seen
    pub min: f32,
}

impl MetricsHistory {
    /// Create a new empty history
    pub fn new() -> Self {
        Self {
            data: VecDeque::with_capacity(MAX_HISTORY_LEN),
            max: f32::MIN,
            min: f32::MAX,
        }
    }

    /// Push a new value
    pub fn push(&mut self, value: f32) {
        if !value.is_finite() {
            return;
        }
        if self.data.len() >= MAX_HISTORY_LEN {
            self.data.pop_front();
        }
        self.data.push_back(value);

        // Recompute the extrema because the previous one may have just expired.
        self.max = self.data.iter().copied().fold(f32::MIN, f32::max);
        self.min = self.data.iter().copied().fold(f32::MAX, f32::min);
    }

    /// Get all data points
    pub fn data(&self) -> &VecDeque<f32> {
        &self.data
    }

    /// Get the most recent value
    pub fn latest(&self) -> Option<f32> {
        self.data.back().copied()
    }

    /// Get the number of data points
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Check if empty
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Clear all data
    pub fn clear(&mut self) {
        self.data.clear();
        self.max = f32::MIN;
        self.min = f32::MAX;
    }
}

impl Default for MetricsHistory {
    fn default() -> Self {
        Self::new()
    }
}

/// Notification message to display
#[derive(Debug, Clone)]
pub struct Notification {
    /// Message content
    pub message: String,

    /// Notification level
    pub level: NotificationLevel,

    /// When the notification was created
    pub created_at: Instant,

    /// Duration before auto-dismiss (None = manual dismiss)
    pub duration: Option<Duration>,
}

impl Notification {
    /// Create a success notification
    pub fn success(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            level: NotificationLevel::Success,
            created_at: Instant::now(),
            duration: Some(Duration::from_secs(3)),
        }
    }

    /// Create a warning notification
    pub fn warning(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            level: NotificationLevel::Warning,
            created_at: Instant::now(),
            duration: Some(Duration::from_secs(5)),
        }
    }

    /// Create an error notification
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            level: NotificationLevel::Error,
            created_at: Instant::now(),
            duration: None, // Errors require manual dismiss
        }
    }

    /// Check if notification should be dismissed
    pub fn should_dismiss(&self) -> bool {
        match self.duration {
            Some(duration) => self.created_at.elapsed() >= duration,
            None => false,
        }
    }
}

/// Notification severity level
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationLevel {
    /// Success message
    Success,
    /// Warning message
    Warning,
    /// Error message
    Error,
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvctl::domain::{FanCurvePoint, FanSpeed};

    fn snapshot(index: u32, fan_count: usize) -> GpuStateSnapshot {
        GpuStateSnapshot {
            index,
            name: format!("GPU {index}"),
            temperature: Temperature::new(50),
            fan_speeds: vec![FanSpeed::from_percentage_clamped(50); fan_count],
            fan_policies: vec![Some(FanPolicy::Auto); fan_count],
            power_usage: PowerLimit::from_watts(150),
            power_limit: PowerLimit::from_watts(300),
            gpu_clock: ClockSpeed::default(),
            mem_clock: ClockSpeed::default(),
            utilization: Utilization::default(),
            memory_info: MemoryInfo::default(),
            perf_state: PerformanceState::default(),
            memory_temperature: None,
            ecc_errors: None,
            pcie_metrics: None,
            encoder_util: None,
            decoder_util: None,
            health_score: None,
            timestamp: Instant::now(),
        }
    }

    #[test]
    fn summary_sums_fractional_power_across_devices() {
        let mut state = AppState::new();
        assert_eq!(state.all_gpus_summary().total_power, 0.0);
        for index in 0..2 {
            let mut gpu = GpuState::new(GpuInfo::new(index, "mock".into(), index.to_string()));
            gpu.power_usage = PowerLimit::from_milliwatts(10_750);
            state.gpus.push(gpu);
        }
        assert_eq!(state.all_gpus_summary().total_power, 21.5);
    }

    #[test]
    fn unlinked_controls_and_edits_follow_uuid_when_indices_temporarily_overlap() {
        let mut state = AppState::new();
        for uuid in ["first", "second"] {
            state
                .gpus
                .push(GpuState::new(GpuInfo::new(0, uuid.into(), uuid.into())));
        }
        state.selected_gpu = 1;
        state.linked_gpus = false;
        assert_eq!(state.target_gpu_uuids(), ["second"]);
        state.set_gpu_pending_power("first", Some(PowerLimit::from_watts(100)));
        state.set_gpu_editor_curve("first", 1, 0, FanCurve::default(), true);
        assert!(state.pending_power_limit.is_none());
        assert!(state.editing_curves.is_empty());
        state.set_gpu_editor_curve("second", 1, 0, FanCurve::default(), true);
        assert!(state.is_curve_enabled(0));
        state.linked_gpus = true;
        assert_eq!(state.target_gpu_uuids(), ["first", "second"]);
    }

    #[test]
    fn successful_sample_clears_stale_age_and_keeps_history_bounded() {
        let start = Instant::now();
        let mut gpu = GpuState::new(GpuInfo::new(0, "mock".into(), "uuid".into()));
        for i in 0..=MAX_HISTORY_LEN {
            let mut next = snapshot(0, 0);
            next.timestamp = start + std::time::Duration::from_secs(i as u64);
            gpu.update_from_snapshot(next);
        }
        assert_eq!(gpu.sample_times.len(), MAX_HISTORY_LEN);
        assert_eq!(
            gpu.sample_times.front(),
            Some(&(start + std::time::Duration::from_secs(1)))
        );
        gpu.poll_failed = true;
        let now = gpu.last_update + std::time::Duration::from_secs(8);
        assert_eq!(gpu.stale_age_seconds(now), Some(8));
        let mut next = snapshot(0, 0);
        next.timestamp = now;
        gpu.update_from_snapshot(next);
        assert_eq!(gpu.stale_age_seconds(now), None);
    }

    #[test]
    fn refresh_finishing_after_a_newer_poll_keeps_the_newer_reading_and_history() {
        let info = GpuInfo::new(0, "mock".into(), "uuid".into());
        let mut discovery = GpuState::new(info.clone().with_driver_version("new driver".into()));
        let limit = PowerLimit::from_watts(200);
        discovery.power_constraints = Some(PowerConstraints::new(limit, limit, limit));
        discovery.thresholds.slowdown = Some(Temperature::new(85));
        discovery.update_from_snapshot(snapshot(0, 1));
        assert_eq!(discovery.info.fan_count, 1);
        let mut current = GpuState::new(GpuInfo::new(1, "renamed".into(), info.uuid));
        let mut newer = snapshot(0, 2);
        newer.timestamp = discovery.last_update + Duration::from_secs(1);
        newer.temperature = Temperature::new(65);
        newer.power_usage = PowerLimit::from_milliwatts(15_625);
        current.update_from_snapshot(newer);
        let mut state = AppState::new();
        state.gpus.push(current);
        state.replace_gpus_preserving_selection(vec![discovery]);
        assert_eq!(state.gpus[0].temperature.as_celsius(), 65);
        assert_eq!(state.gpus[0].power_history.data().back(), Some(&15.625));
        assert_eq!(
            state.gpus[0].info.driver_version.as_deref(),
            Some("new driver")
        );
        assert_eq!(state.gpus[0].info.index, 1);
        assert_eq!(state.gpus[0].info.name, "renamed");
        assert_eq!(state.gpus[0].info.fan_count, 2);
        assert_eq!(
            state.gpus[0].thresholds.slowdown,
            Some(Temperature::new(85))
        );
        assert_eq!(state.gpus[0].power_constraints.unwrap().max, limit);
        assert_eq!(state.gpus[0].sample_times.len(), 1);
    }

    #[test]
    fn refresh_preserves_only_matching_uuid_history_and_appends_the_new_sample() {
        let mut state = AppState::new();
        let start = Instant::now();
        let sample = |uuid: &str, index, time, temperature| {
            let mut gpu = GpuState::new(GpuInfo::new(index, uuid.into(), uuid.into()));
            let mut read = snapshot(index, 0);
            read.timestamp = time;
            read.temperature = Temperature::new(temperature);
            gpu.update_from_snapshot(read);
            gpu
        };
        state.gpus = vec![sample("a", 0, start, 40), sample("b", 1, start, 80)];
        let later = start + std::time::Duration::from_secs(3);
        state.replace_gpus_preserving_selection(vec![
            sample("b", 0, later, 81),
            sample("c", 1, later, 50),
        ]);
        assert_eq!(state.gpus[0].sample_times, [start, later]);
        assert_eq!(
            state.gpus[0].temp_history.data(),
            &VecDeque::from([80.0, 81.0])
        );
        assert_eq!(state.gpus[0].power_history.len(), 2);
        assert_eq!(state.gpus[0].gpu_util_history.len(), 2);
        assert_eq!(state.gpus[1].sample_times, [later]);
    }

    #[test]
    fn test_metrics_history() {
        let mut history = MetricsHistory::new();
        assert!(history.is_empty());

        history.push(50.0);
        history.push(60.0);
        history.push(55.0);

        assert_eq!(history.len(), 3);
        assert_eq!(history.latest(), Some(55.0));
        assert_eq!(history.max, 60.0);
        assert_eq!(history.min, 50.0);
    }

    #[test]
    fn test_metrics_history_max_size() {
        let mut history = MetricsHistory::new();

        // Fill beyond capacity
        for i in 0..=MAX_HISTORY_LEN {
            history.push(i as f32);
        }

        assert_eq!(history.len(), MAX_HISTORY_LEN);
        // Oldest value (0) should be gone
        assert_eq!(history.data().front(), Some(&1.0));
    }

    #[test]
    fn metrics_history_recomputes_expired_extrema_and_ignores_non_finite_values() {
        let mut old_max = MetricsHistory::new();
        old_max.push(10_000.0);
        for i in 0..MAX_HISTORY_LEN {
            old_max.push(i as f32);
        }
        assert_eq!(old_max.max, (MAX_HISTORY_LEN - 1) as f32);
        assert_eq!(old_max.min, 0.0);

        let mut old_min = MetricsHistory::new();
        old_min.push(-10_000.0);
        for i in 0..MAX_HISTORY_LEN {
            old_min.push(i as f32);
        }
        old_min.push(f32::NAN);
        assert_eq!(old_min.max, (MAX_HISTORY_LEN - 1) as f32);
        assert_eq!(old_min.min, 0.0);
        assert_eq!(old_min.len(), MAX_HISTORY_LEN);
    }

    #[test]
    fn test_notification_auto_dismiss() {
        let notif = Notification::success("Test");
        assert!(!notif.should_dismiss()); // Just created

        let error = Notification::error("Error");
        assert!(!error.should_dismiss()); // Errors never auto-dismiss
    }

    #[test]
    fn test_app_state_default() {
        let state = AppState::default();
        assert_eq!(state.current_view, View::Dashboard);
        assert!(state.gpus.is_empty());
        assert_eq!(state.selected_gpu, 0);
    }

    #[test]
    fn gpu_editor_buffers_are_isolated_between_devices() {
        let mut first = GpuState::new(GpuInfo::new(
            3,
            "First GPU".to_string(),
            "GPU-FIRST".to_string(),
        ));
        first.fan_speeds = vec![FanSpeed::new(40).unwrap()];
        let mut second = GpuState::new(GpuInfo::new(
            7,
            "Second GPU".to_string(),
            "GPU-SECOND".to_string(),
        ));
        second.fan_speeds = vec![FanSpeed::new(50).unwrap(), FanSpeed::new(55).unwrap()];

        let first_curve = FanCurve::new(
            vec![FanCurvePoint::new(50, FanSpeed::new(45).unwrap())],
            FanSpeed::new(30).unwrap(),
        )
        .unwrap();
        let second_curve = FanCurve::new(
            vec![FanCurvePoint::new(60, FanSpeed::new(70).unwrap())],
            FanSpeed::new(35).unwrap(),
        )
        .unwrap();

        let mut state = AppState::new();
        state.gpus = vec![first, second];
        state.init_curves_for_gpu(1);
        state.editing_curves[0] = Some(first_curve.clone());
        state.curve_control_enabled[0] = true;
        state.pending_power_limit = Some(PowerLimit::from_watts(225));

        state.select_gpu(1);
        assert_eq!(state.editing_curves, vec![None, None]);
        assert_eq!(state.curve_control_enabled, vec![false, false]);
        assert_eq!(state.pending_power_limit, None);
        state.editing_curves[1] = Some(second_curve.clone());
        state.pending_power_limit = Some(PowerLimit::from_watts(275));

        state.select_gpu(0);
        assert_eq!(state.editing_curves, vec![Some(first_curve)]);
        assert_eq!(state.curve_control_enabled, vec![true]);
        assert_eq!(state.pending_power_limit, Some(PowerLimit::from_watts(225)));

        state.select_gpu(1);
        assert_eq!(state.editing_curves[1], Some(second_curve));
        assert_eq!(state.pending_power_limit, Some(PowerLimit::from_watts(275)));
    }

    #[test]
    fn resizing_fan_editors_preserves_still_valid_entries() {
        let curve = FanCurve::new(
            vec![FanCurvePoint::new(50, FanSpeed::new(45).unwrap())],
            FanSpeed::new(30).unwrap(),
        )
        .unwrap();
        let mut state = AppState::new();
        state.editing_curves = vec![Some(curve.clone()), None];
        state.curve_control_enabled = vec![true, false];
        state.selected_curve_fan = 1;

        state.init_curves_for_gpu(1);
        assert_eq!(state.editing_curves, vec![Some(curve)]);
        assert_eq!(state.curve_control_enabled, vec![true]);
        assert_eq!(state.selected_curve_fan, 0);

        state.init_curves_for_gpu(0);
        assert!(state.editing_curves.is_empty());
        assert!(state.curve_control_enabled.is_empty());
        assert_eq!(state.selected_curve_fan, 0);
    }

    #[test]
    fn gpu_refresh_preserves_selection_and_editors_by_uuid() {
        let mut first = GpuState::new(GpuInfo::new(
            3,
            "First GPU".to_string(),
            "GPU-FIRST".to_string(),
        ));
        first.fan_speeds = vec![FanSpeed::new(40).unwrap()];
        let mut second = GpuState::new(GpuInfo::new(
            7,
            "Second GPU".to_string(),
            "GPU-SECOND".to_string(),
        ));
        second.fan_speeds = vec![FanSpeed::new(50).unwrap()];

        let curve = FanCurve::new(
            vec![FanCurvePoint::new(60, FanSpeed::new(70).unwrap())],
            FanSpeed::new(35).unwrap(),
        )
        .unwrap();

        let mut state = AppState::new();
        state.gpus = vec![first, second];
        state.select_gpu(1);
        state.editing_curves[0] = Some(curve.clone());
        state.curve_control_enabled[0] = true;
        state.pending_power_limit = Some(PowerLimit::from_watts(275));

        let mut refreshed_second = GpuState::new(GpuInfo::new(
            1,
            "Second GPU".to_string(),
            "GPU-SECOND".to_string(),
        ));
        refreshed_second.fan_speeds = vec![FanSpeed::new(55).unwrap()];
        let mut refreshed_first = GpuState::new(GpuInfo::new(
            9,
            "First GPU".to_string(),
            "GPU-FIRST".to_string(),
        ));
        refreshed_first.fan_speeds = vec![FanSpeed::new(45).unwrap()];

        state.replace_gpus_preserving_selection(vec![refreshed_second, refreshed_first]);

        assert_eq!(state.selected_gpu, 0);
        assert_eq!(state.current_gpu().unwrap().info.uuid, "GPU-SECOND");
        assert_eq!(state.editing_curves, vec![Some(curve)]);
        assert_eq!(state.curve_control_enabled, vec![true]);
        assert_eq!(state.pending_power_limit, Some(PowerLimit::from_watts(275)));
    }

    #[test]
    fn polling_resizes_editor_buffers_when_selected_gpu_fan_count_changes() {
        let mut gpu = GpuState::new(GpuInfo::new(3, "GPU".to_string(), "GPU-STABLE".to_string()));
        gpu.fan_speeds = vec![FanSpeed::from_percentage_clamped(50)];

        let mut state = AppState::new();
        state.gpus = vec![gpu];
        state.init_curves_for_gpu(1);

        state.update_gpu_by_uuid("GPU-STABLE", snapshot(8, 3));
        assert_eq!(state.editing_curves.len(), 3);
        assert_eq!(state.curve_control_enabled.len(), 3);
        assert_eq!(state.current_gpu().map(|gpu| gpu.index), Some(8));

        state.update_gpu(snapshot(8, 0));
        assert!(state.editing_curves.is_empty());
        assert!(state.curve_control_enabled.is_empty());
        assert_eq!(state.selected_curve_fan, 0);
    }

    #[test]
    fn notifications_keep_a_bounded_activity_history() {
        let mut state = AppState::new();
        for index in 0..14 {
            state.set_notification(Notification::success(format!("event {index}")));
        }

        assert_eq!(state.notification_history.len(), 12);
        assert_eq!(
            state
                .notification_history
                .front()
                .map(|notification| notification.message.as_str()),
            Some("event 2")
        );
        assert_eq!(
            state
                .notification
                .as_ref()
                .map(|notification| notification.message.as_str()),
            Some("event 13")
        );
    }

    #[test]
    fn pending_confirmation_can_be_confirmed_or_cancelled() {
        let mut state = AppState::new();
        state.request_confirmation(
            PendingAction::PowerLimit,
            "Apply power limit",
            "Apply to linked GPUs",
        );
        assert_eq!(
            state
                .take_pending_confirmation()
                .map(|confirmation| confirmation.action),
            Some(PendingAction::PowerLimit)
        );

        state.request_confirmation(
            PendingAction::FanCurve,
            "Apply curve",
            "Apply to linked GPUs",
        );
        state.cancel_pending_confirmation();
        assert!(state.pending_confirmation.is_none());
    }
}
