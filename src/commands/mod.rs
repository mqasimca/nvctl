//! Command handlers
//!
//! Each command handler orchestrates the execution of a CLI command.

pub mod alerts;
pub mod auto;
pub mod control;
pub mod cuda_status;
pub mod events;
pub mod fan;
pub mod health;
pub mod info;
pub mod list;
pub mod measure;
pub mod power;
pub mod processes;
pub mod profile;
mod runtime;
pub mod selection;
pub mod thermal;

pub use alerts::run_alerts;
pub use auto::run_auto;
pub use control::run_control;
pub use fan::run_fan;
pub use health::run_health;
pub use info::run_info;
pub use list::run_list;
pub use power::run_power;
pub use processes::run_processes;
pub use profile::run_profile;
pub use selection::GpuSelector;
pub use thermal::run_thermal;

pub mod watch;

#[cfg(feature = "cuda")]
pub mod benchmark;

#[cfg(feature = "cuda")]
pub mod diagnostics;
