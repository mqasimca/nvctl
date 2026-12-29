# nvctl

A fast, safe NVIDIA GPU control tool written in Rust. Manage fan speeds, power limits, and thermal settings via NVML.

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org/)

## Features

### CLI Tool
- **[CUDA benchmarks and tuning](nvctl-cuda/README.md)** (optional) - Stress tests, VRAM checks, power sweeps and fan calibration
- **Fan Control** - Manual speed control and automatic fan curves
- **Power Management** - Set and monitor GPU power limits with constraint validation
- **Thermal Monitoring** - Real-time temperature and threshold management
- **Acoustic Limiting** - GPU temperature targets for noise control
- **Health Monitoring** - Comprehensive GPU health scoring with issue detection
- **Process Monitoring** - List GPU processes with memory usage and filtering
- **Workload Automation** - Switch saved profiles when games, renderers, or CUDA jobs appear
- **Alert System** - Configurable alerts for temperature, power, and hardware issues
- **Advanced Metrics** - ECC errors, PCIe bandwidth, memory temperature, video encoder/decoder
- **Multi-GPU Support** - Target by index, name, or UUID
- **Multiple Output Formats** - Table, JSON, and compact output
- **Dry-Run Mode** - Preview changes before applying
- **Transactional Profiles** - Validate every GPU first and restore the original state on exit or failure
- **Daemon Mode** - Continuous control loop with custom fan curves
- **Configuration Files** - TOML-based persistent configuration

### GUI Application (nvctl-gui)
- **Glossy Glassmorphism Design** - Modern, vibrant interface with glass effects
- **Real-time Monitoring** - Live gauges for temperature, fan speed, power, and utilization
- **Advanced Metrics Dashboard** - ECC errors, PCIe bandwidth, memory temp, video encoder/decoder
- **Health Score Widget** - Visual GPU health gauge with component breakdown
- **Interactive Fan Curves** - Drag-and-drop curve editor with visual feedback
- **Multi-GPU Dashboard** - Overview of all GPUs with link/unlink control
- **Profile System** - Save and load configuration profiles
- **Multi-Series Graphs** - Historical tracking of temperature, power, and performance
- **Benchmark and Optimization** (optional CUDA build) - Compare saved benchmark runs, generate four workload-specific power profiles and test VRAM
- **Per-Fan Control** - Individual fan speed control with cooler target info

## Installation

### Linux x86-64 downloads

Starting with v1.2.1, [GitHub Releases](https://github.com/mqasimca/nvctl/releases/latest)
offers two editions. Both include the CLI and GUI.

| Edition | Archive | SHA-256 file |
| --- | --- | --- |
| Standard • NVML monitoring and controls | `nvctl-linux-x86_64.tar.gz` | `checksums.txt` |
| CUDA • Standard features plus benchmarks, power sweeps and VRAM diagnostics | `nvctl-cuda-linux-x86_64.tar.gz` | `checksums-cuda.txt` |

The CUDA edition loads the NVIDIA driver at runtime. No local toolkit or
Rust compiler is needed. Workloads require a driver exposing CUDA API 13
or newer and a visible GPU with compute capability 7.0 or newer.

Run these commands from an empty directory. Use `suffix=""` for Standard.

```bash
suffix="-cuda"
base=https://github.com/mqasimca/nvctl/releases/latest/download
curl -fLO "$base/nvctl${suffix}-linux-x86_64.tar.gz"
curl -fLO "$base/checksums${suffix}.txt"
sha256sum -c "checksums${suffix}.txt" && tar -xzf "nvctl${suffix}-linux-x86_64.tar.gz"
./nvctl cuda-status
./nvctl-gui
```

Both archives use the same executable names. To install the chosen edition
system-wide, run `sudo install -m 755 nvctl nvctl-gui /usr/local/bin/`.
Separate executable downloads use `nvctl-cuda` and `nvctl-gui-cuda` for
the CUDA edition. Make them executable before running them directly.

### From Source

```bash
git clone https://github.com/mqasimca/nvctl.git
cd nvctl

# Build CLI tool
cargo build --release
sudo cp target/release/nvctl /usr/local/bin/

# Build GUI (optional)
cargo build --release --package nvctl-gui
sudo cp target/release/nvctl-gui /usr/local/bin/
```

### Requirements

- NVIDIA GPU with proprietary driver installed
- NVIDIA driver version 520+ recommended
- Linux with libnvidia-ml.so available (included with nvidia-utils)

### Optional CUDA benchmarks and tuning

Version 1.2.0 adds CUDA benchmarks, VRAM diagnostics, fan calibration and
workload-specific power profiles. The GUI also saves benchmark history.

The default CLI and GUI build without CUDA. To compile the CUDA edition, install
CUDA 13.x development headers (including cuRAND), libclang and a compatible
driver. Set `CUDA_HOME` to the toolkit root if detection fails. The host uses
[NVIDIA CUDA Rust](https://github.com/NVIDIA/cuda-rust). The bundled kernels
target SM 7.0 or newer.

```bash
cargo build --release --locked --features cuda
cargo build --release --locked -p nvctl-gui --features cuda
./target/release/nvctl benchmark --gpu 0 --duration 10
./target/release/nvctl optimize --gpu 0 --target efficiency --dry-run
./target/release/nvctl-gui
```

The benchmark can draw the GPU's full power limit. The optimizer preview
lists candidate limits without starting a workload or changing settings.
Use the binaries in `target/release/` to try the CUDA build. `make install`
rebuilds the default CLI without CUDA.

See the [CUDA guide](nvctl-cuda/README.md) for workloads, temporary hardware
changes, [RTX 5080 results](nvctl-cuda/README.md#example-from-a-geforce-rtx-5080)
and [profile import](nvctl-cuda/README.md#save-and-preview-a-recommendation).

## Quick Start

```bash
# List all GPUs
nvctl list

# Show GPU information
nvctl info --all

# Check GPU health
nvctl health

# List processes using GPU
nvctl processes --top 5

# Check fan status
nvctl fan status

# Set fan to manual mode and 75% speed
sudo nvctl fan policy manual
sudo nvctl fan speed 75

# Set power limit to 250W
sudo nvctl power limit 250

# View alert rules
nvctl alerts rules

# Preview changes without applying
nvctl --dry-run fan speed 100
```

## GUI Application

Launch the graphical interface for visual GPU control:

```bash
# Run GUI (release mode for smooth animations)
make gui

# Or directly
nvctl-gui
```

### GUI Features

- **Dashboard** - Real-time gauges with glassmorphic design
  - Temperature, fan speed, power, and utilization gauges
  - ECC memory error tracking
  - PCIe bandwidth and link status visualization
  - Memory temperature monitoring (GDDR6X)
  - Video encoder/decoder utilization
  - GPU health score with component breakdown
  - Quick stats (clocks, VRAM, P-state)
- **Fan Control** - Interactive fan curve editor with drag-and-drop points
- **Power Control** - Slider-based power limit adjustment with constraints display
- **Thermal Control** - Acoustic temperature-limit monitoring and adjustment on supported GPUs
- **Profiles** - Save/load/delete configuration profiles
- **Benchmark** (CUDA builds) - Run a 10-second test on the selected GPU and compare results across runs
- **[Optimization](nvctl-cuda/README.md#optimize-in-the-gui)** (CUDA builds) - Sweep power limits, view live charts, import a CLI report, save or apply measured presets, and check VRAM
- **Settings** - System information, keyboard shortcuts, and detected GPU status

### GUI Make Commands

```bash
make gui          # Run GUI (release mode)
make gui-dev      # Run GUI (debug mode)
make gui-check    # Check GUI code (fmt + clippy)
make gui-test     # Run GUI tests
make gui-build    # Build GUI release binary
```

## Screenshots

### Dashboard
Real-time monitoring with all GPU metrics at a glance.

![Dashboard](screenshots/dashboard.png)

### Fan Control
Interactive fan curve editor with drag-and-drop temperature/speed points.

![Fan Control](screenshots/fan-control.png)

### Power Management
Precise power limit control with visual feedback.

![Power Control](screenshots/power.png)

### Thermal Control
Acoustic temperature-limit monitoring and adjustment on supported GPUs.

![Thermal Control](screenshots/thermal.png)

### Benchmark history

The CUDA Benchmark view groups runs by time for the selected GPU. Green
highlights the best measured throughput per watt for each workload.

![Benchmark history after restarting nvctl](screenshots/benchmark.png)

### Optimization

The CUDA-enabled GUI compares measured power limits for the selected GPU.
Each sweep recommends a Balanced setting and generates Quiet, Performance,
Balanced and Efficiency profiles. Save all four without applying them, or
select a measured row and save it under a custom name. The GUI keeps the
latest 20 benchmarks and sweeps across sessions. This example shows a saved
RTX 5080 compute sweep with Balanced selected.

![Optimization view comparing five power limits and four presets](screenshots/optimization.png)

### Profile Management
Save and load GPU configuration profiles.

![Profiles](screenshots/profile.png)

### Settings
System information, shortcuts, detected GPUs, and the configured polling interval.

![Settings](screenshots/settings.png)

## CLI Usage

### Listing GPUs

```bash
nvctl list
nvctl list --format json
```

### GPU Information

```bash
nvctl info                    # All available details (default)
nvctl info --all              # Explicitly request all details
nvctl info --fan              # Fan info only
nvctl info --power            # Power info only
nvctl info --thermal          # Thermal info only
nvctl info --ecc              # ECC memory errors
nvctl info --pcie             # PCIe bandwidth and link status
nvctl info --memory-temp      # Memory temperature (GDDR6X)
nvctl info --video            # Video encoder/decoder utilization
nvctl --gpu 0 info --all      # Specific GPU
nvctl --gpu-name "RTX 5080" info  # By name
```

### Live telemetry

`nvctl watch` streams temperature, power, GPU utilization, and per-fan speed. Select GPUs with the usual global flags. Each sampling round emits one record per selected UUID. Stop with Ctrl-C or use `--count` to capture a fixed number of rounds.

```bash
nvctl watch --gpu 0
nvctl watch --interval 2 --count 30 --format json > telemetry.jsonl
```

JSON Lines records contain a UTC timestamp, GPU index and UUID, temperature in °C, power in watts, utilization in percent, and an array of fan speeds in percent. The dashboard samples the same measurements in the background. Its history uses elapsed time and survives device refreshes for GPUs with the same UUID.

### Measure energy and throttling

```bash
nvctl measure --gpu 0 --duration 60
nvctl measure --duration 60 --format json
```

Each selected GPU gets one result with elapsed seconds, whole-GPU watt-hours, average watts, and seconds spent under each clock limit. All workloads on the GPU contribute. Throttle reasons can overlap. An unsupported counter or a counter that decreased during the interval appears as `N/A` in text and `null` in JSON. If the whole-GPU energy counter resets, all counter differences for that GPU are unavailable. Ctrl-C finishes the interval early and prints the measurement.

### CUDA workloads

These commands require a [CUDA-enabled build](#optional-cuda-benchmarks-and-tuning).
Select one GPU. Each timed trial includes an additional second of warmup.

| Command | Purpose |
| --- | --- |
| `nvctl benchmark --gpu 0 --type compute` | Measure FP32 throughput and whole-GPU efficiency |
| `nvctl benchmark --gpu 0 --type memory` | Measure logical memory bandwidth |
| `nvctl stress --gpu 0 --duration 60` | Sustain the same workload for a longer interval |
| `nvctl memtest --gpu 0 --duration 30` | Check alternating patterns in one 128 MiB allocation |
| `nvctl memtest --gpu 0 --percent-free 75 --dry-run` | Preview the [extended VRAM test](nvctl-cuda/README.md#extended-vram-diagnostics) |
| `nvctl optimize --gpu 0 --target quiet --dry-run` | Preview a power sweep that aims to retain at least 90% of baseline throughput |
| `nvctl optimize --gpu 0 --type compute --target balanced --format json` | Run a live sweep and export four measured profiles in `presets` |
| `nvctl fan calibrate --gpu 0 --dry-run` | Preview fan speed targets for testing cooling under load |

Without `--dry-run`, optimization and calibration temporarily change hardware
settings and usually require administrator privileges. See the
[CUDA guide](nvctl-cuda/README.md#compare-power-limits) for restoration,
temperature cutoffs and JSON output.

### Monitor GPU faults

```bash
nvctl events --gpu 0
nvctl events --json > faults.jsonl
```

Each live Xid notification includes the UTC observation time, GPU UUID, and NVIDIA Xid code. Output stays quiet until an event arrives. Ctrl-C stops monitoring. GPUs without Xid support are reported on stderr and skipped. NVML can return the latest Xid code for multiple pending events.

### Fan Control

```bash
# Check status
nvctl fan status

# Set control policy
sudo nvctl fan policy manual   # Enable manual control
sudo nvctl fan policy auto     # Return to automatic

# Set fan speed (switches the target fan to manual policy)
sudo nvctl fan speed 50        # All fans to 50%
sudo nvctl fan speed 80 --fan-index 0  # Specific fan

# Dry run
nvctl --dry-run fan speed 100
```

### Power Management

```bash
# Check current power status
nvctl power status

# Set power limit
sudo nvctl power limit 250     # Set to 250W

# Dry run
nvctl --dry-run power limit 300
```

### Thermal Control

Control the acoustic temperature limit. The GPU throttles performance to maintain the target temperature (same as GeForce Experience temperature target).

```bash
# Check thermal status
nvctl thermal status

# Set acoustic temperature limit
sudo nvctl thermal limit 80

# Dry run
nvctl --dry-run thermal limit 75
```

Note: Not all GPUs support acoustic temperature limits.

### Health Monitoring

Check overall GPU health with component-specific scoring:

```bash
# Check GPU health
nvctl health

# JSON output for monitoring
nvctl health --format json
```

Health scoring covers:
- **Thermal Health** - Temperature vs. thresholds
- **Power Health** - Power usage efficiency
- **Memory Health** - ECC errors and utilization
- **Performance Health** - Utilization and throttling
- **PCIe Health** - Link status and errors

### Process Monitoring

List processes running on the GPU with memory usage:

```bash
# List all processes
nvctl processes

# Show top 5 by memory
nvctl processes --top 5

# Sort by PID instead of memory
nvctl processes --sort-pid

# Filter by process type
nvctl processes --process-type graphics
nvctl processes --process-type compute
nvctl processes --process-type both  # Hybrid graphics+compute processes

# JSON output
nvctl processes --format json
```

Process types:
- **Graphics** - Display/rendering workloads
- **Compute** - CUDA/OpenCL compute tasks
- **Graphics+Compute** - Hybrid workloads

### Workload-Aware Profiles

The CLI uses the same profile files as the GUI in
`~/.config/nvctl/profiles`. Profiles can contain GPU-specific settings keyed by
UUID and/or a `default` entry. List and inspect them with:

```bash
nvctl profile list
nvctl profile show Performance
```

Run one profile in the foreground. Fan curves continue to update while the
process runs, and the power limit, acoustic target, fan policies, and manual fan
speeds captured at startup are restored on Ctrl-C or any error:

```bash
# Preview one full apply/restore cycle without changing the GPU
nvctl --dry-run profile run Performance --single-use

# Keep the profile active until Ctrl-C
sudo nvctl profile run Performance
```

Workload automation evaluates case-insensitive process globs reported by NVML.
The highest-priority matching rule wins; configuration order breaks priority
ties. Minimum-match durations, release delay, and transition cooldown prevent
rapid switching:

```bash
# Explain the current decision without applying anything
nvctl auto explain

# Test one decision and restoration cycle
nvctl --dry-run auto run --single-use --force

# Run until Ctrl-C (requires automation.enabled = true)
sudo nvctl auto run

# Inspect a running process or its last decision
nvctl auto status
```

Only one automation process can run at a time. Mutating CLI commands also take
per-GPU ownership locks, so profile sessions, automation, the control loop, and
one-shot fan/power/thermal writes cannot race on the same GPU. `auto status`
keeps an explicit restoration error visible if the original GPU state could not
be restored. Automation runs in the foreground so a service manager such as
systemd can supervise it. See
[`examples/automation/nvctl.toml`](examples/automation/nvctl.toml) for a complete
RTX 5080 example with `Quiet` and `Performance` power profiles. Profile power
values are stored in milliwatts because that is NVML's native unit; `300000`
means 300 W. Check your own supported range with `nvctl power status` before
changing those values.

### Alert System

Monitor GPU metrics with configurable alerts:

```bash
# List configured alert rules
nvctl alerts rules

# List active alerts
nvctl alerts list

# Start alert monitoring daemon
nvctl alerts start

# Stop alert daemon
nvctl alerts stop

# Acknowledge an alert
nvctl alerts ack <alert-id>

# Silence an alert
nvctl alerts silence <alert-id>

# Clear resolved alerts
nvctl alerts clear

# Test alert configuration
nvctl alerts test
```

Default alert rules (in `~/.config/nvctl/alerts.toml`):
- High GPU temperature (>80°C for 30s)
- Critical temperature (>85°C for 10s)
- Emergency temperature (>90°C, shutdown risk)
- High power usage (>95% for 60s)
- ECC uncorrectable errors detected
- PCIe link errors/replay counter

### Daemon Mode (Fan Curves)

Run a continuous control loop with custom fan curves:

```bash
sudo nvctl control \
  --speed-pair 40:30 \
  --speed-pair 50:40 \
  --speed-pair 60:50 \
  --speed-pair 70:70 \
  --speed-pair 80:100 \
  --interval 5
```

This sets:
- 30% fan speed at 40°C
- 40% at 50°C
- 50% at 60°C
- 70% at 70°C
- 100% at 80°C+

Options:
- `--interval N` - Check temperature every N seconds (default: 5)
- `--single-use` - Apply once and exit
- `--retry` - Retry on errors
- `--retry-interval N` - Retry wait time in seconds (default: 10)
- `--default-speed N` - Speed below first curve point (default: 30)
- `--power-limit N` - Also enforce power limit in watts

For quieter operation around a curve step, set `hysteresis_celsius` in `[fan]` or in an individual profile’s fan curve. The GUI exposes the same setting under **Fan Curves → Downward hysteresis**. With a 3°C margin and a 75°C step, the speed increases at 75°C and can decrease once the temperature falls below 72°C. The default margin is zero.

With power limit:

```bash
sudo nvctl control \
  --speed-pair 60:50 \
  --speed-pair 80:100 \
  --power-limit 280
```

### Global Options

```bash
nvctl [OPTIONS] <COMMAND>

Options:
  -v, --verbose          Enable verbose output
      --format <FORMAT>  Output format [table|json|compact]
      --gpu <INDEX>      Target GPU by index (0-based)
      --gpu-name <NAME>  Target GPU by name (partial match)
      --gpu-uuid <UUID>  Target GPU by UUID
      --dry-run          Preview changes without applying
  -c, --config <FILE>    Path to config file
  -h, --help             Print help
  -V, --version          Print version
```

## Configuration

Create `~/.config/nvctl/config.toml`:

```toml
[general]
verbose = false
dry_run = false
interval = 5

[gpu]
index = 0

[fan]
default_speed = 30
hysteresis_celsius = 0

[[fan.curve]]
temperature = 40
speed = 30

[[fan.curve]]
temperature = 60
speed = 50

[[fan.curve]]
temperature = 75
speed = 70

[[fan.curve]]
temperature = 85
speed = 100

[power]
limit_watts = 300

[thermal]
acoustic_limit = 83

[automation]
enabled = false
interval_seconds = 2
cooldown_seconds = 10
release_delay_seconds = 5
fallback_profile = "Quiet"

[[automation.rules]]
name = "games"
profile = "Performance"
processes = ["steam_app_*", "*game*"]
process_type = "graphics"
priority = 100
min_duration_seconds = 3
```

Use with:

```bash
nvctl --config ~/.config/nvctl/config.toml control

# Or set environment variable
export NVCTL_CONFIG=~/.config/nvctl/config.toml
nvctl control
```

## Output Formats

### Table (default)

```bash
nvctl info --power
```

### JSON

```bash
nvctl info --power --format json
```

```json
{
  "gpu_name": "NVIDIA GeForce RTX 4090",
  "gpu_index": 0,
  "current_usage_watts": 85,
  "limit_watts": 450,
  "min_limit_watts": 150,
  "max_limit_watts": 600,
  "default_limit_watts": 450
}
```

Commands that produce multiple records emit one JSON array, so stdout always contains one valid JSON document.

### Compact

```bash
nvctl info --power --format compact
```

## Permissions

Read operations and the alert daemon normally run as the current user. Depending on the driver and system policy, GPU mutation commands may require elevated privileges:

```bash
# Works without sudo
nvctl list
nvctl info
nvctl fan status
nvctl power status
nvctl health
nvctl processes
nvctl alerts list
nvctl alerts rules

# May require sudo
sudo nvctl fan policy manual
sudo nvctl fan speed 75
sudo nvctl power limit 250
sudo nvctl thermal limit 80
```

For non-root mutation access, use an administrator-defined, least-privilege device or service policy appropriate for your distribution. Avoid world-writable NVIDIA device nodes.

## Troubleshooting

### CUDA command or Benchmark tab missing

Run `nvctl cuda-status` or open **Settings → Detected GPUs**. The standard
edition omits the workload commands and tabs. Download the
[CUDA edition](#linux-x86-64-downloads) or build both applications with
[`--features cuda`](#optional-cuda-benchmarks-and-tuning). The CUDA edition
disables new workloads on incompatible GPUs while keeping NVML controls
and saved results available. See the
[CUDA troubleshooting guide](nvctl-cuda/README.md#stopping-and-troubleshooting)
for device visibility, energy counters and restoration checks.

### "NVML library not found"

Ensure NVIDIA drivers are installed:

```bash
# Check driver
nvidia-smi

# Library location
ldconfig -p | grep libnvidia-ml

# Arch Linux
sudo pacman -S nvidia-utils

# Ubuntu/Debian
sudo apt install nvidia-utils-xxx  # Replace with driver version

# Fedora
sudo dnf install nvidia-driver-libs
```

### "Insufficient permissions"

Use sudo for the individual mutation command, or ask an administrator to configure a least-privilege policy (see Permissions).

### "Fan control not available"

Some GPUs (especially mobile/laptop) don't support manual fan control via NVML. Check with `nvctl info --fan`.

### "Fan speed won't change"

1. Set policy to manual first: `sudo nvctl fan policy manual`
2. Then set speed: `sudo nvctl fan speed 75`

### "GPU not found"

```bash
# List available GPUs
nvctl list

# Check NVML directly
nvidia-smi -L

# Verify driver
lsmod | grep nvidia
```

## Building

The standard binaries and `make check` work without a CUDA toolkit.
Release automation builds the CUDA edition in a separate container. Standard tests include the mock GPU backend. CUDA checks run in a
separate CI job with NVIDIA development headers and libclang.

| Command | Checks |
| --- | --- |
| `make check` | Formatting, Clippy and workspace tests |
| `make check-cuda` | All-feature Clippy, tests and docs with [CUDA headers](#optional-cuda-benchmarks-and-tuning) |
| `make check-ptx` | Rebuild and compare the bundled kernels with the [pinned Rust nightly](nvctl-cuda/README.md#kernel-development) |
| `cargo package -p nvctl-cuda -p nvctl --locked` | Package and verify both crates together locally |

For a crates.io release, publish `nvctl-cuda` first and wait for its version to
appear in the index before publishing `nvctl`. Cargo resolves the versioned
dependency even when the optional CUDA feature is disabled.

```bash
# Build release binary (outputs to bin/)
make build

# Run all quality checks
make check

# Full CI pipeline (clean + checks + build)
make ci-full

# Show all available targets
make help
```

### Individual Commands

```bash
make release    # Build optimized release binary
make debug      # Build debug binary
make test       # Run tests
make lint       # Run clippy
make fmt        # Format code
make clean      # Remove build artifacts
make doc        # Generate and open documentation
make install    # Install to /usr/local/bin (requires sudo)
```

### Running

```bash
make run ARGS='list --format json'
make run-release ARGS='info --all'
```

## Shell Completions

nvctl supports tab-completion for bash, zsh, and fish.

### Generate and Install (Recommended)

```bash
# Generate completions for all shells
make completions

# Install system-wide (requires sudo)
sudo make install-completions
```

### Manual Generation

```bash
# Generate for specific shell
nvctl completions bash > nvctl.bash
nvctl completions zsh > _nvctl
nvctl completions fish > nvctl.fish
```

### Manual Installation

**Bash:**
```bash
# System-wide
sudo cp nvctl.bash /usr/share/bash-completion/completions/nvctl

# User only
mkdir -p ~/.local/share/bash-completion/completions
cp nvctl.bash ~/.local/share/bash-completion/completions/nvctl
```

**Zsh:**
```bash
# System-wide
sudo cp _nvctl /usr/share/zsh/site-functions/_nvctl

# User only (add to fpath in .zshrc)
mkdir -p ~/.zfunc
cp _nvctl ~/.zfunc/_nvctl
# Add to .zshrc: fpath=(~/.zfunc $fpath)
```

**Fish:**
```bash
# System-wide
sudo cp nvctl.fish /usr/share/fish/vendor_completions.d/nvctl.fish

# User only
cp nvctl.fish ~/.config/fish/completions/nvctl.fish
```

## Contributing

1. Fork the repository
2. Create a feature branch
3. Write tests for new functionality
4. Ensure all tests pass: `cargo test`
5. Ensure no clippy warnings: `cargo clippy -- -D warnings`
6. Submit a pull request

### Code Standards

- No `.unwrap()` or `.expect()` in library code - use Result
- All public items must have `///` documentation
- Domain types validate input on construction
- Tests required for new functionality
- Follow existing patterns in the codebase

## License

MIT License - see [LICENSE](LICENSE) for details.

## Acknowledgments

- [nvml-wrapper](https://crates.io/crates/nvml-wrapper) - Rust bindings for NVML
- [clap](https://crates.io/crates/clap) - CLI argument parsing
- [iced](https://crates.io/crates/iced) - Cross-platform GUI framework for the GUI application
- NVIDIA for the NVML library
