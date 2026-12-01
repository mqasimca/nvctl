//! Fan-related domain types
//!
//! Provides validated types for fan speed, curves, and policies.

use crate::error::DomainError;
use serde::{de::Error as _, Deserialize, Deserializer, Serialize};
use std::fmt;

/// Fan speed percentage (0-100)
///
/// Validated on construction to ensure the value is within valid range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct FanSpeed(u8);

impl FanSpeed {
    /// Minimum valid fan speed
    pub const MIN: u8 = 0;
    /// Maximum valid fan speed
    pub const MAX: u8 = 100;

    /// Create a new FanSpeed with validation
    ///
    /// # Errors
    /// Returns `DomainError::InvalidFanSpeed` if value > 100
    pub fn new(value: u8) -> Result<Self, DomainError> {
        if value > Self::MAX {
            return Err(DomainError::InvalidFanSpeed(value));
        }
        Ok(Self(value))
    }

    /// Create a fan speed by clamping the percentage to the valid range.
    ///
    /// Use [`FanSpeed::new`] when invalid input should be rejected instead.
    pub const fn from_percentage_clamped(value: u8) -> Self {
        Self(if value > Self::MAX { Self::MAX } else { value })
    }

    /// Create a FanSpeed without validation (for internal use)
    ///
    /// # Safety
    /// Caller must ensure value <= 100
    pub(crate) const fn new_unchecked(value: u8) -> Self {
        Self(value)
    }

    /// Get the speed as a percentage value (0-100)
    #[inline]
    pub const fn as_percentage(&self) -> u8 {
        self.0
    }

    /// Get the speed as a fraction (0.0-1.0)
    #[inline]
    pub fn as_fraction(&self) -> f32 {
        self.0 as f32 / 100.0
    }
}

impl fmt::Display for FanSpeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}%", self.0)
    }
}

impl TryFrom<u8> for FanSpeed {
    type Error = DomainError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<FanSpeed> for u8 {
    fn from(speed: FanSpeed) -> Self {
        speed.0
    }
}

impl From<FanSpeed> for u32 {
    fn from(speed: FanSpeed) -> Self {
        speed.0 as u32
    }
}

/// A single point on a fan curve
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanCurvePoint {
    /// Temperature threshold in Celsius
    pub temperature: i32,
    /// Target fan speed at this temperature
    pub speed: FanSpeed,
}

impl FanCurvePoint {
    /// Create a new fan curve point
    pub fn new(temperature: i32, speed: FanSpeed) -> Self {
        Self { temperature, speed }
    }
}

/// A fan curve defining speed based on temperature
///
/// Points are sorted by temperature in ascending order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FanCurve {
    hysteresis_celsius: u8,
    /// Curve points sorted by temperature
    points: Vec<FanCurvePoint>,
    /// Default speed when temperature is below the first point
    default_speed: FanSpeed,
}

impl FanCurve {
    /// Create a new fan curve from points
    ///
    /// Points will be sorted by temperature. Returns error if empty.
    ///
    /// # Errors
    /// Returns `DomainError::EmptyFanCurve` if points is empty
    pub fn new(
        mut points: Vec<FanCurvePoint>,
        default_speed: FanSpeed,
    ) -> Result<Self, DomainError> {
        if points.is_empty() {
            return Err(DomainError::EmptyFanCurve);
        }

        // Sort by temperature ascending
        points.sort_by_key(|p| p.temperature);

        for pair in points.windows(2) {
            if pair[0].temperature == pair[1].temperature {
                return Err(DomainError::InvalidFanCurve(format!(
                    "duplicate temperature point at {}°C",
                    pair[0].temperature
                )));
            }
            if pair[1].speed < pair[0].speed {
                return Err(DomainError::InvalidFanCurve(
                    "fan speed must not decrease as temperature rises".to_string(),
                ));
            }
        }

        if default_speed > points[0].speed {
            return Err(DomainError::InvalidFanCurve(
                "default speed must not exceed the first curve-point speed".to_string(),
            ));
        }

        Ok(Self {
            hysteresis_celsius: 0,
            points,
            default_speed,
        })
    }

    /// Get the target fan speed for a given temperature
    ///
    /// Uses step-based lookup (no interpolation):
    /// - Below first point: returns default_speed
    /// - At or above a point: returns that point's speed
    pub fn speed_for_temperature(&self, temp: i32) -> FanSpeed {
        // Find the highest point that is <= temp
        let mut result = self.default_speed;

        for point in &self.points {
            if temp >= point.temperature {
                result = point.speed;
            } else {
                break;
            }
        }

        result
    }

    /// Hold previously reached steps until the temperature falls below their downward margin.
    pub fn with_hysteresis(mut self, celsius: u8) -> Self {
        self.hysteresis_celsius = celsius;
        self
    }

    pub fn hysteresis_celsius(&self) -> u8 {
        self.hysteresis_celsius
    }

    pub fn controlled_speed(&self, temp: i32, current: FanSpeed) -> FanSpeed {
        let rising = self.speed_for_temperature(temp);
        if self.hysteresis_celsius == 0 || current <= rising {
            return rising;
        }
        let upper = temp.saturating_add(i32::from(self.hysteresis_celsius));
        self.points
            .iter()
            .rev()
            .find(|point| point.temperature <= upper && point.speed <= current)
            .map_or(rising, |point| point.speed.max(rising))
    }

    /// Revalidate edited points while retaining the curve settings.
    pub fn with_points(&self, points: Vec<FanCurvePoint>) -> Result<Self, DomainError> {
        Self::new(points, self.default_speed)
            .map(|curve| curve.with_hysteresis(self.hysteresis_celsius))
    }

    /// Get the curve points
    pub fn points(&self) -> &[FanCurvePoint] {
        &self.points
    }

    /// Get the default speed
    pub fn default_speed(&self) -> FanSpeed {
        self.default_speed
    }

    /// Create a default fan curve
    pub fn default_curve() -> Self {
        Self {
            hysteresis_celsius: 0,
            points: vec![
                FanCurvePoint::new(40, FanSpeed::new_unchecked(30)),
                FanCurvePoint::new(60, FanSpeed::new_unchecked(50)),
                FanCurvePoint::new(75, FanSpeed::new_unchecked(80)),
                FanCurvePoint::new(85, FanSpeed::new_unchecked(100)),
            ],
            default_speed: FanSpeed::new_unchecked(30),
        }
    }
}

#[derive(Deserialize)]
struct FanCurveRepresentation {
    #[serde(default)]
    hysteresis_celsius: u8,
    points: Vec<FanCurvePoint>,
    default_speed: FanSpeed,
}

impl<'de> Deserialize<'de> for FanCurve {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let representation = FanCurveRepresentation::deserialize(deserializer)?;
        Self::new(representation.points, representation.default_speed)
            .map(|curve| curve.with_hysteresis(representation.hysteresis_celsius))
            .map_err(D::Error::custom)
    }
}

impl Default for FanCurve {
    fn default() -> Self {
        Self::default_curve()
    }
}

/// Fan control policy
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum FanPolicy {
    /// GPU controls fan speed automatically
    #[default]
    Auto,
    /// Manual fan speed control
    Manual,
}

/// What component a fan/cooler is designed to cool
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoolerTarget {
    /// Cooler cools nothing specific
    None,
    /// Cooler targets the GPU die
    Gpu,
    /// Cooler targets memory chips
    Memory,
    /// Cooler targets power supply/VRMs
    PowerSupply,
    /// Cooler targets all GPU-related components
    All,
    /// Unknown target
    Unknown(u32),
}

impl CoolerTarget {
    /// Create from raw NVML value
    pub fn from_raw(value: u32) -> Self {
        match value {
            1 => CoolerTarget::None,
            2 => CoolerTarget::Gpu,
            4 => CoolerTarget::Memory,
            8 => CoolerTarget::PowerSupply,
            14 => CoolerTarget::All, // GPU | Memory | PowerSupply
            _ => CoolerTarget::Unknown(value),
        }
    }

    /// Get a human-readable description
    pub fn description(&self) -> &'static str {
        match self {
            CoolerTarget::None => "No specific target",
            CoolerTarget::Gpu => "GPU die",
            CoolerTarget::Memory => "Memory",
            CoolerTarget::PowerSupply => "VRM/Power",
            CoolerTarget::All => "All components",
            CoolerTarget::Unknown(_) => "Unknown",
        }
    }

    /// Suggest a position based on target
    pub fn suggested_position(&self) -> &'static str {
        match self {
            CoolerTarget::Gpu => "Center",
            CoolerTarget::Memory => "Side",
            CoolerTarget::PowerSupply => "Back/Exhaust",
            CoolerTarget::All => "Main",
            _ => "Unknown",
        }
    }
}

impl fmt::Display for CoolerTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.description())
    }
}

/// Information about a single fan/cooler
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FanInfo {
    /// Fan index (0-based)
    pub index: u32,
    /// What this fan cools
    pub target: CoolerTarget,
    /// User-defined label (e.g., "Front Left", "Back Exhaust")
    pub label: Option<String>,
}

impl FanInfo {
    /// Create new fan info
    pub fn new(index: u32, target: CoolerTarget) -> Self {
        Self {
            index,
            target,
            label: None,
        }
    }

    /// Set a custom label
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Get display name (label or auto-generated)
    pub fn display_name(&self) -> String {
        if let Some(ref label) = self.label {
            label.clone()
        } else {
            format!(
                "Fan {} ({})",
                self.index + 1,
                self.target.suggested_position()
            )
        }
    }
}

impl fmt::Display for FanPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FanPolicy::Auto => write!(f, "Auto"),
            FanPolicy::Manual => write!(f, "Manual"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hysteresis_only_delays_falling_steps_and_survives_edits_and_serialization() {
        let curve = FanCurve::default().with_hysteresis(3);
        let speed = FanSpeed::from_percentage_clamped;
        for (temp, current, expected) in [
            (75, 30, 80),
            (74, 80, 80),
            (72, 80, 80),
            (71, 80, 50),
            (72, 65, 50),
            (20, 100, 30),
            (i32::MAX, 100, 100),
        ] {
            assert_eq!(
                curve.controlled_speed(temp, speed(current)),
                speed(expected)
            );
        }
        let edited = curve.with_points(curve.points().to_vec()).unwrap();
        assert_eq!(edited, curve);
        let mut json = serde_json::to_value(&edited).unwrap();
        assert_eq!(
            serde_json::from_value::<FanCurve>(json.clone()).unwrap(),
            curve
        );
        json.as_object_mut().unwrap().remove("hysteresis_celsius");
        assert_eq!(
            serde_json::from_value::<FanCurve>(json)
                .unwrap()
                .controlled_speed(74, speed(80)),
            speed(50)
        );
    }

    #[test]
    fn test_fan_speed_valid() {
        assert!(FanSpeed::new(0).is_ok());
        assert!(FanSpeed::new(50).is_ok());
        assert!(FanSpeed::new(100).is_ok());
    }

    #[test]
    fn test_fan_speed_invalid() {
        assert!(FanSpeed::new(101).is_err());
        assert!(FanSpeed::new(255).is_err());
    }

    #[test]
    fn test_fan_speed_clamping_constructor() {
        assert_eq!(FanSpeed::from_percentage_clamped(75).as_percentage(), 75);
        assert_eq!(
            FanSpeed::from_percentage_clamped(u8::MAX).as_percentage(),
            100
        );
    }

    #[test]
    fn test_fan_speed_display() {
        let speed = FanSpeed::new(75).unwrap();
        assert_eq!(speed.to_string(), "75%");
    }

    #[test]
    fn test_fan_speed_as_fraction() {
        let speed = FanSpeed::new(50).unwrap();
        assert!((speed.as_fraction() - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn test_fan_curve_empty() {
        let result = FanCurve::new(vec![], FanSpeed::new_unchecked(30));
        assert!(matches!(result, Err(DomainError::EmptyFanCurve)));
    }

    #[test]
    fn test_fan_curve_sorting() {
        let points = vec![
            FanCurvePoint::new(80, FanSpeed::new_unchecked(100)),
            FanCurvePoint::new(40, FanSpeed::new_unchecked(30)),
            FanCurvePoint::new(60, FanSpeed::new_unchecked(50)),
        ];

        let curve = FanCurve::new(points, FanSpeed::new_unchecked(20)).unwrap();
        let temps: Vec<_> = curve.points().iter().map(|p| p.temperature).collect();
        assert_eq!(temps, vec![40, 60, 80]);
    }

    #[test]
    fn fan_curve_rejects_unsafe_or_ambiguous_steps() {
        let decreasing = vec![
            FanCurvePoint::new(40, FanSpeed::new_unchecked(70)),
            FanCurvePoint::new(80, FanSpeed::new_unchecked(30)),
        ];
        assert!(FanCurve::new(decreasing, FanSpeed::new_unchecked(20)).is_err());

        let duplicate = vec![
            FanCurvePoint::new(60, FanSpeed::new_unchecked(40)),
            FanCurvePoint::new(60, FanSpeed::new_unchecked(50)),
        ];
        assert!(FanCurve::new(duplicate, FanSpeed::new_unchecked(20)).is_err());

        let points = vec![FanCurvePoint::new(40, FanSpeed::new_unchecked(30))];
        assert!(FanCurve::new(points, FanSpeed::new_unchecked(50)).is_err());
    }

    #[test]
    fn fan_curve_deserialization_preserves_invariants() {
        let empty = r#"{"points":[],"default_speed":30}"#;
        assert!(serde_json::from_str::<FanCurve>(empty).is_err());

        let decreasing = r#"{"points":[{"temperature":40,"speed":80},{"temperature":80,"speed":20}],"default_speed":20}"#;
        assert!(serde_json::from_str::<FanCurve>(decreasing).is_err());
    }

    #[test]
    fn test_fan_curve_speed_lookup() {
        let curve = FanCurve::default_curve();

        // Below first point - returns default
        assert_eq!(curve.speed_for_temperature(30).as_percentage(), 30);

        // At first point
        assert_eq!(curve.speed_for_temperature(40).as_percentage(), 30);

        // Between points - returns lower point's speed
        assert_eq!(curve.speed_for_temperature(50).as_percentage(), 30);
        assert_eq!(curve.speed_for_temperature(70).as_percentage(), 50);

        // At exact points
        assert_eq!(curve.speed_for_temperature(60).as_percentage(), 50);
        assert_eq!(curve.speed_for_temperature(75).as_percentage(), 80);
        assert_eq!(curve.speed_for_temperature(85).as_percentage(), 100);

        // Above last point
        assert_eq!(curve.speed_for_temperature(95).as_percentage(), 100);
    }

    #[test]
    fn test_fan_policy_display() {
        assert_eq!(FanPolicy::Auto.to_string(), "Auto");
        assert_eq!(FanPolicy::Manual.to_string(), "Manual");
    }
}
