# CUDA benchmarks and tuning

Use `benchmark` to measure one workload at the current power limit. Use
`optimize` to compare several limits under the same load. Start with the
[prebuilt CUDA edition](../README.md#linux-x86-64-downloads) or
[build from source](../README.md#optional-cuda-benchmarks-and-tuning).
Run the commands below from the extracted archive or repository root in
the same Bash shell. The JSON examples use `jq`.

## Check compatibility

`nvctl cuda-status` reports compatibility per selected NVML GPU. Use
`nvctl cuda-status --gpu 0 --format json` for automation. Check the
`available` boolean in each array entry. A successful status query can
report unavailable devices. The probe checks driver loading, UUID visibility
and compute capability without starting a workload. It does not test free
VRAM, kernel compilation, energy counters or permission to modify hardware.

In the GUI, **Settings → Detected GPUs** shows the result for each device.
Benchmark and Optimization disable workload buttons on unavailable devices.
If CUDA cannot see a GPU that NVML lists, check driver access and
`CUDA_VISIBLE_DEVICES`, then restart the application.

## Choose a workload

```bash
nv=./nvctl  # From a source build use ./target/release/nvctl
"$nv" cuda-status
"$nv" list
"$nv" benchmark --gpu 0 --type compute --duration 10
"$nv" benchmark --gpu 0 --type memory --duration 10
"$nv" stress --gpu 0 --type compute --duration 60
"$nv" memtest --gpu 0 --duration 30
```

Select one GPU with `--gpu`, `--gpu-name` or `--gpu-uuid`. The index comes from
NVML. nvctl matches it to the CUDA device by UUID, even if CUDA enumerates
devices in a different order. The selected GPU must be visible to CUDA.

| Workload | What the result measures |
| --- | --- |
| Compute | FP32 GFLOP/s over 128 MiB. Each thread updates eight independent values with 256 fused multiply-adds per value. Each multiply-add counts as two operations. |
| Memory | Logical GB/s read and written by an in-place XOR over 128 MiB. `bandwidth` is an alias for `memory`. Caching can affect the result. |
| Memtest | Verified passes per second. Each pass writes an address-based pattern, transforms it on the GPU and checks the result on the CPU. The seed alternates between passes. Only one 128 MiB allocation is covered. |

`stress` and `benchmark` run the same continuous workload and print a report
when complete. Both default to 10 seconds of compute. Timings include kernel
launches, synchronization and sampling. Each trial starts with a separate
one-second warmup. Memtest timing also includes host transfers and verification.

For an interactive comparison, start `./nvctl-gui` from the archive, select a GPU
and open **Benchmark**. Run compute or memory, adjust the limit in **Power**
after the trial, then repeat the same test. Each run lasts 10 seconds after
warmup and targets only the selected GPU, even in linked mode. Check linked
mode before changing settings in **Power**. Green marks the best throughput
per watt for each workload on that GPU. The GUI keeps the latest 20
successful GUI benchmarks and sweeps across
GPUs in `$XDG_DATA_HOME/nvctl/benchmarks.json` (normally
`~/.local/share/nvctl/benchmarks.json`). Each entry includes the device UUID,
UTC completion time and measured trial summaries. Close the GUI before
removing the file to clear history. If loading fails, the GUI preserves the
file and keeps new results in memory. CLI runs and imported reports stay
separate from this history.

In **Optimization**, open the latest compute or memory sweep for the
selected GPU. nvctl rechecks its UUID and power range and recalculates the
presets. Loading history never applies settings. The live graph is available
only for the current run.

## Optimize in the GUI

1. Select the GPU on the dashboard and open **Optimization**. Choose
   **Optimize compute** or **Optimize memory**. The dialog lists the caps,
   workload, device UUID and estimated time. Confirm to begin.
2. Watch temperature, power and throughput. Each limit gets one second of
   warmup and ten seconds of measurement. The graph scales the series
   independently. **Stop** cancels the worker and starts cleanup. Wait for
   completion before starting another test.
3. Select a preset or any measured row. Compare retained throughput and
   measured watts against the first trial. The bars show throughput per watt.
4. **Save all four profiles** creates a separate power-only profile for each
   goal. Names contain the workload and a short GPU identifier. A name
   collision stops the batch before saving. This does not set a default
   profile or change the GPU.
5. **Save** writes a new power-only profile for the selected row. Edit its name to
   avoid a collision. **Apply** changes the selected GPU's cap after
   confirmation. **Restore baseline** sets the first cap in the displayed
   sweep. A manual change can persist after closing the GUI. The sweep
   itself attempts to restore the starting limit before returning results.

| Preset | Selection rule |
| --- | --- |
| Quiet | Lowest average watts at or above 90% of baseline throughput |
| Performance | Best efficiency at or above 95% of baseline throughput |
| Balanced | Best efficiency at or above 90% of baseline throughput |
| Efficiency | Best measured throughput per watt |

Presets can coincide. The GUI recommends Balanced for each workload. It
selects the most efficient measured cap that retains at least 90% of that
workload’s starting throughput. The first row is always the baseline.

Starting a sweep clears that GPU’s previous comparison, including imported
results. Starting a VRAM test clears only its previous memory result.
Cancellation and failure leave the corresponding result empty. Other GPUs
keep their results. A successful sweep updates the cached limit to the
restored baseline. **Apply** and **Restore baseline** update it immediately
after readback. If a power operation fails, wait for a successful fresh
reading before applying settings or saving the current configuration.

### Permissions and imported results

The GUI tries NVML directly. If that fails with a permission error, the
optional **Allow sudo -n** checkbox permits the confirmed operation to run
`/usr/bin/sudo -n -- /usr/bin/nvidia-smi -i <UUID> -pl <watts>`. This only
covers power changes in Optimization, including restoration. It starts off
disabled, never prompts for a password and requires existing authorization
for every write. Ensure access will remain available throughout the sweep.
Closing the GUI requests cancellation and waits for the worker. If restoration
fails, check the GUI process log or terminal for the UUID, original limit in
milliwatts and a recovery command in watts. Verify the UUID and starting limit
before running that command. Confirm the result with
`nvidia-smi --query-gpu=uuid,power.limit --format=csv`.

Alternatively, run the CLI sweep below and enter the path to `sweep.json`
in **Import sweep**. Use a completed JSON report from the selected GPU
(up to 1 MiB). The GUI checks the trial caps against the GPU's range and
recalculates efficiency. Importing does not apply settings. The report has
trial summaries only, so the live graph is unavailable after import.
**Restore baseline** uses the imported starting cap, which may differ from
the current setting.

## Extended VRAM diagnostics

```bash
"$nv" memtest --gpu 0 --percent-free 75 --dry-run
"$nv" memtest --gpu 0 --percent-free 75 --duration 30 --format json
```

Close other memory-intensive applications first. Choose 1–90% of currently
free memory. The test rounds down to 32 MiB chunks and reserves at least
512 MiB at allocation time. Other applications can still allocate memory.
The test aborts if the reserve is no longer available during allocation.
The GUI offers 25% and 75% in **Optimization**, with a ten-second minimum.

Every pass fills all chunks before reading any of them back. The six
patterns are address-based values, their inverse, alternating bits, their
inverse, zeros and ones. The CPU verifies each word. A mismatch stops the
test and reports the pattern, logical byte offset, expected value and
observed value. Ctrl-C or **Stop** cancels between chunks.

Duration is a minimum in extended mode. The test finishes at least one
six-pattern suite and completes the current pass before reporting success.
`verified_mib` counts unique allocated capacity, regardless of the number
of passes. On the test RTX 5080 a 70% run checked 10,848 MiB across all six
patterns. A passing result covers only the tested allocation. Omit
`--percent-free` to keep the original 128 MiB quick test.

## Compare power limits

Close unrelated GPU workloads and stop other GPU controllers. The dry run
reads the current limit and device constraints without launching kernels or
changing settings. The live command usually requires administrator privileges.

```bash
"$nv" optimize --gpu 0 --target efficiency --duration 10 --dry-run
sudo "$nv" optimize --gpu 0 --target efficiency --duration 10 --format json > sweep.json
"$nv" power status --gpu 0
```

The first trial uses the current power limit. The next targets are 90%, 80%,
70% and 60% of that limit, rounded down to whole watts and bounded by the
GPU minimum. Duplicate limits are skipped. Five 10-second trials take about
55 seconds plus setup. The starting limit can differ from the factory default.

- **Performance** maximizes throughput per watt while retaining at least 95% of baseline throughput.
- **Balanced** uses the same rule with a 90% floor.
- **Efficiency** selects the highest throughput per measured watt.
- **Quiet** selects the lowest measured wattage among trials retaining at least
  90% of initial throughput. This uses power as a proxy for noise. nvctl does
  not measure sound levels.

All four targets need a working NVML energy counter. The recommendation applies
to the chosen workload. Repeat the sweep under comparable conditions and
check the selected cap with the application you actually use.

### Read the results

```bash
jq '.trials[] | {limit_mw, average_power_watts, rate, unit, rate_per_watt,
                  peak_c, final_c, throttle_seconds}' sweep.json
```

`limit_mw` is a configured ceiling in milliwatts. `average_power_watts`
comes from the change in whole-GPU energy over the timed interval, including
other applications. `rate_per_watt` divides the reported rate by that average.
Temperature peaks include warmup. Unsupported counters appear as `null`.
Clock-limit durations can overlap.

If all trials draw less than the lowest cap and `sw_power_cap` stays near
zero, small efficiency differences may simply reflect run-to-run variation.
Try compute if a memory test leaves the cap unused. For a real application,
use [nvctl measure](../README.md#measure-energy-and-throttling) alongside
the application's own throughput measurement.

### Example from a GeForce RTX 5080

One compute sweep on driver 620.85.02 used a 400 W starting cap, a 250 W
minimum and 10 timed seconds per setting. The original, lighter kernel drew
only 192–194 W at every cap. The current kernel reached each power limit.
These figures come from the current kernel only.

| Cap | Average draw | FP32 TFLOP/s | Throughput retained | Efficiency gain | Peak °C |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 400 W | 399.7 W | 49.97 | 100.0% | Baseline | 61 |
| 360 W | 359.8 W | 48.27 | 96.6% | +7.3% | 61 |
| 320 W | 319.8 W | 46.16 | 92.4% | +15.5% | 59 |
| 280 W | 279.8 W | 43.49 | 87.0% | +24.3% | 57 |
| 250 W | 249.9 W | 40.15 | 80.4% | +28.5% | 55 |

The efficiency target selected **250 W**. Applying the quiet criterion to
the same measurements gives **320 W**, the lowest draw that kept at least
90% of baseline throughput. Neither thermal slowdown counter increased.
The original 400 W cap was restored. These short synthetic trials cannot
predict game frame rates or steady-state temperatures.

### Hardware validation on 2026-12-29

On an RTX 5080 with driver 620.85.02, both fans started in Auto and the
power limit was 400 W. The CLI ran each workload at 400, 360, 320, 280 and
250 W for five measured seconds per cap. These are separate runs from the
ten-second example above.

| Check | Observed result |
| --- | --- |
| Interrupted sweep | At 360 W a second nvctl power writer was rejected. SIGINT cancelled the sweep and restored 400 W. |
| Compute | Quiet and Balanced selected 320 W. Performance selected 360 W. Efficiency selected 250 W. Peak temperature was 59 °C. |
| Memory | All goals selected the 400 W baseline. Measured draw stayed between 162.6 and 162.9 W across all five limits. |
| Fan calibration | All four targets completed with a 60 °C peak. Both fans returned to Auto. |
| Extended VRAM | Six pattern passes verified 11,616 MiB of 15,521 MiB free in 13.88 seconds. Peak temperature was 40 °C. |
| Profile export | All eight generated TOML files loaded and passed a CLI profile dry run in an isolated configuration. |

The 320 W compute trial retained 92.4% of baseline throughput, improved
throughput per watt by 15.3% and reduced measured draw from 399.1 W to
319.7 W. The memory workload never reached even the lowest cap. Its small
differences do not establish a benefit from changing the limit.

Initial calibration checks stopped when fan speed lagged the requested
setting or varied by a few percentage points. Each stop restored automatic
control. The final run verified the exact commanded target separately from
the reported speed. See [fan checks](#check-fan-response) for the limits.

## Save and preview a recommendation

A successful live sweep embeds a TOML profile in `recommended_profile_toml`.
It contains only the selected GPU's power limit. nvctl leaves installation
and activation to you. All targets use the same single-profile name.
The default CLI target remains `efficiency`. Choose `--target balanced` to
match the GUI recommendation.

Every completed sweep also includes `presets` with four independent names,
milliwatt limits and TOML profiles derived from the same trials. Select
`--type compute` or `--type memory` to measure the intended workload. To
inspect the decisions and extract one profile to the current directory
without overwriting an existing file, use a report you generated locally.

```bash
jq '.presets[] | {target, name, limit_mw}' sweep.json
(
  set -eC
  name=$(jq -er '.presets[] | select(.target == "balanced") | .name' sweep.json)
  [[ "$name" =~ ^CUDA-(compute|memory)-Balanced-[a-zA-Z0-9]+$ ]]
  jq -er '.presets[] | select(.target == "balanced") | .profile_toml' sweep.json > "$name.toml"
)
```


The following Bash example uses `jq` and the default profile directory.
It refuses to replace an existing profile. If you configured
`automation.profiles_dir`, use that directory instead.

```bash
profiles="${XDG_CONFIG_HOME:-$HOME/.config}/nvctl/profiles"
(
  set -eC
  profile=$(jq -er '.recommended_profile_toml | strings | select(length > 0)' sweep.json)
  uuid=$(jq -er '.gpu_uuid' sweep.json)
  mkdir -p "$profiles"
  printf '%s\n' "$profile" > "$profiles/cuda-optimized.toml"
  "$nv" profile show cuda-optimized
  "$nv" --gpu-uuid "$uuid" --dry-run profile run cuda-optimized --single-use
)
```

The filename stem must match the profile's internal name. To retain a second
recommendation, rename both before importing another sweep. Profile power
limits are stored in milliwatts, so 320 W appears as `power_limit = 320000`.

For a foreground session, first confirm the privileged process can see the
same profile. By default `sudo` may look in root's configuration directory.
Use the same explicit configuration for both commands if you have configured
a custom profile directory. Press Ctrl-C to restore the previous settings.

```bash
uuid=$(jq -er '.gpu_uuid' sweep.json)
sudo XDG_CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}" "$nv" profile show cuda-optimized
sudo XDG_CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}" "$nv" --gpu-uuid "$uuid" profile run cuda-optimized
```

## Check fan response

Disable custom fan curves on the target GPU before calibration or a power
sweep. The GUI daemon holds the GPU lock until it returns the last controlled
fan to automatic mode. While a CLI command owns the lock, the daemon skips
that GPU and retries on its next cycle. Other vendors’ controllers may ignore
the lock, so stop them separately.

```bash
"$nv" fan status --gpu 0
"$nv" fan calibrate --gpu 0 --dry-run
sudo "$nv" fan calibrate --gpu 0 --duration 30 --format json > fans.json
jq '.results[] | {target_percent: .[0], peak_c: .[1].peak_c, final_c: .[1].final_c}' fans.json
"$nv" fan status --gpu 0
```

Calibration temporarily sets all fans on the selected GPU to 50%, 65%, 80%
and 95% under compute load. High speeds can be loud. Targets below the
highest initial fan speed are skipped. At least two targets and readable fan
policies are required. Calibration checks each fan’s manual policy and
exact NVML target before, during and after each trial. The driver must
support `nvmlDeviceGetTargetFanSpeed`. Reported speed can lag the command.
Before loading the GPU, nvctl allows up to five seconds for every fan to
reach 90% of its requested percentage. A lower reading during a trial, a
changed command, or a read error stops calibration and triggers restoration.
These percentages do not measure physical RPM.

On the RTX 5080 above, five seconds per target yielded final temperatures of
62, 62, 62 and 61 °C respectively. This confirmed the control sequence and
restoration of both automatic fan policies. The short intervals did not
establish a stable temperature at each speed. Allow cooling to settle before
using the measurements to edit a curve.

## Stopping and troubleshooting

- Workloads check GPU temperature between batches and stop on Ctrl-C, a
  temperature read failure or a reading of at least 85 °C. A batch can
  finish before the stop takes effect.
- Optimization and calibration take the GPU mutation lock and attempt
  restoration on completion, cancellation and errors. After a crash, forced
  kill or driver failure, check `power status` and `fan status` against the
  starting state. Fan speeds can take time to settle after returning to Auto.
- If a CUDA command is missing, check `"$nv" cuda-status`.
  The installed binary can differ from the local build. Default Makefile
  builds omit the CUDA feature.
- If CUDA cannot find a GPU listed by nvctl, check `CUDA_VISIBLE_DEVICES`
  and driver access in the environment running the command. A successful
  dry run only establishes NVML access.
- If energy data is unavailable, use `benchmark` to measure throughput.
  The optimizer cannot rank caps without energy readings.

## Kernel development

The host uses NVIDIA's `cuda-core` and `cuda-bindings`. The driver compiles
the bundled PTX at runtime. Normal builds use stable Rust. After editing
`kernels.rs` or `layout.rs`, regenerate the PTX from the repository root.

```bash
rustup toolchain install nightly-2026-12-29 --profile minimal --target nvptx64-nvidia-cuda
(cd nvctl-cuda && rustc +nightly-2026-12-29 --crate-type lib \
  --target nvptx64-nvidia-cuda -C opt-level=3 --emit asm=kernels.ptx kernels.rs)
make check-ptx
make check-cuda
```

CI runs `make check-ptx` on a CPU runner. It compares the newly compiled
PTX byte for byte with `kernels.ptx` without overwriting the checked-in file.
Update the pinned nightly in the Makefile, CI workflow and these instructions
together. Keep the launch geometry and operation count in sync with the kernels.
Rebuild the CLI and GUI after regenerating PTX. Run a short benchmark on a
CUDA device to check the driver can load and execute the updated kernels.
