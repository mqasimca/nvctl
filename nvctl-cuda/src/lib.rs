#![cfg(feature = "driver")]
//! Synchronous CUDA workloads. No NVML ordinals cross this boundary.
use cuda_core::{Device, DeviceBuffer, Function, Stream};
use std::sync::Arc;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[path = "../layout.rs"]
mod layout;
const THREADS: u32 = 256;
const ELEMENTS: u32 = 1 << 25;
const _: () = assert!(ELEMENTS.is_multiple_of(THREADS * layout::PLANES as u32));

pub struct Workload {
    stream: Arc<Stream>,
    data: DeviceBuffer<u32>,
    kernel: Function,
    compute: bool,
}

impl Workload {
    pub fn new(uuid: &str, compute: bool) -> Result<Self> {
        let stream = open_stream(uuid)?;
        let ctx = stream.context();
        let module = ctx.load_module_from_ptx_src(include_str!("../kernels.ptx"))?;
        let kernel = module.load_function(if compute { "compute" } else { "memory" })?;
        let data = if compute {
            let seed: Vec<_> = (0..ELEMENTS)
                .map(|i| ((i as f32) / ELEMENTS as f32).to_bits())
                .collect();
            DeviceBuffer::from_host(&stream, &seed)?
        } else {
            DeviceBuffer::zeroed(&stream, ELEMENTS as usize)?
        };
        Ok(Self {
            stream,
            data,
            kernel,
            compute,
        })
    }

    /// FP32 operations or logical bytes read plus written per launch.
    pub fn units(&self) -> u64 {
        self.data.len() as u64
            * if self.compute {
                2 * layout::ITERATIONS as u64
            } else {
                8
            }
    }

    pub fn step(&mut self) -> Result<()> {
        self.data.context().bind_to_thread()?;
        let mut ptr = self.data.cu_deviceptr();
        let mut args = [std::ptr::addr_of_mut!(ptr).cast()];
        // SAFETY: both kernels take one pointer to 4-byte elements. Both fixed
        // lengths divide evenly into blocks. Compute processes eight planes
        // of grid length. Memory processes one. The buffer is private to this stream.
        let planes = if self.compute {
            layout::PLANES as u32
        } else {
            1
        };
        let status = unsafe {
            cuda_bindings::cuLaunchKernel(
                self.kernel.cu_function(),
                self.data.len() as u32 / THREADS / planes,
                1,
                1,
                THREADS,
                1,
                1,
                0,
                self.stream.cu_stream(),
                args.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(format!("CUDA launch failed ({status})").into());
        }
        self.stream.synchronize()?;
        Ok(())
    }

    pub fn verify_pattern(&mut self, seed: u32) -> Result<()> {
        if self.compute {
            return Err("memory workload required".into());
        }
        let mut host: Vec<_> = (0..self.data.len() as u32).map(|i| i ^ seed).collect();
        self.data.copy_from_host(&self.stream, &host)?;
        self.step()?;
        self.data.copy_to_host(&self.stream, &mut host)?;
        for (i, word) in host.into_iter().enumerate() {
            if word != (i as u32 ^ seed ^ 0xa5a5a5a5) {
                return Err(format!("VRAM mismatch at byte offset {}", i * 4).into());
            }
        }
        Ok(())
    }
}

/// Query the driver and GPU without retaining a CUDA context or allocating VRAM.
pub fn compatibility(uuid: &str) -> Result<String> {
    let (_, description) = resolve(uuid)?;
    Ok(description)
}

fn check_capability(major: i32, minor: i32) -> Result<()> {
    if major < 7 {
        return Err(format!("Compute capability {major}.{minor} is below the required 7.0").into());
    }
    Ok(())
}

fn resolve(uuid: &str) -> Result<(Device, String)> {
    if let Some(error) = cuda_bindings::cuda_driver_load_error() {
        return Err(format!("Check the NVIDIA driver and libcuda.so.1. {error}").into());
    }
    let count = Device::device_count().map_err(|e| {
        if e.0 == cuda_bindings::cudaError_enum_CUDA_ERROR_NO_DEVICE {
            "No CUDA devices visible. Check CUDA_VISIBLE_DEVICES and device permissions, then restart nvctl.".to_string()
        } else {
            format!("CUDA initialization failed ({e}). Check NVIDIA driver access.")
        }
    })?;
    for ordinal in 0..count {
        let device = Device::new(ordinal as usize)?;
        let mut id = cuda_bindings::CUuuid { bytes: [0; 16] };
        // SAFETY: id is writable and the device handle came from CUDA.
        let status = unsafe { cuda_bindings::cuDeviceGetUuid_v2(&mut id, device.cu_device()) };
        if status != 0 {
            return Err(format!("CUDA UUID query failed ({status})").into());
        }
        let hex: String = id
            .bytes
            .iter()
            .map(|b| format!("{:02x}", *b as u8))
            .collect();
        if uuid
            .strip_prefix("GPU-")
            .is_some_and(|s| s.replace('-', "").eq_ignore_ascii_case(&hex))
        {
            let attribute = |key| -> Result<i32> {
                let mut value = 0;
                // SAFETY: device is live and value is a writable C integer.
                let status = unsafe {
                    cuda_bindings::cuDeviceGetAttribute(&mut value, key, device.cu_device())
                };
                if status != 0 {
                    return Err(format!("CUDA capability query failed ({status})").into());
                }
                Ok(value)
            };
            let major = attribute(
                cuda_bindings::CUdevice_attribute_enum_CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR,
            )?;
            let minor = attribute(
                cuda_bindings::CUdevice_attribute_enum_CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR,
            )?;
            check_capability(major, minor)?;
            let mut version = 0;
            // SAFETY: version is writable for the duration of the call.
            let status = unsafe { cuda_bindings::cuDriverGetVersion(&mut version) };
            if status != 0 {
                return Err(format!("CUDA driver version query failed ({status})").into());
            }
            return Ok((
                device,
                format!(
                    "CUDA driver API {}.{} • Compute capability {major}.{minor}",
                    version / 1000,
                    (version % 1000) / 10
                ),
            ));
        }
    }
    Err(format!("{uuid} is not visible to CUDA. Check CUDA_VISIBLE_DEVICES.").into())
}

fn open_stream(uuid: &str) -> Result<Arc<Stream>> {
    let (device, _) = resolve(uuid)?;
    let ctx = device.primary_context()?;
    let stream = ctx.new_stream()?;
    Ok(stream)
}

/// Keep all chunks resident across writes and readbacks so aliasing between
/// allocations can be detected. Only the two staging buffers live on the CPU.
pub const CHUNK_MIB: u64 = 32;
const WORDS: usize = CHUNK_MIB as usize * 1024 * 1024 / 4;
pub const PATTERNS: [&str; 6] = [
    "address",
    "inverse address",
    "checkerboard",
    "inverse checkerboard",
    "zero",
    "ones",
];

pub struct MemoryTest {
    stream: Arc<Stream>,
    chunks: Vec<DeviceBuffer<u32>>,
    expected: Vec<u32>,
    actual: Vec<u32>,
}

fn pattern(words: &mut [u32], chunk: usize, pass: usize) {
    let mask = if pass % 2 == 0 { 0 } else { u32::MAX };
    match (pass % PATTERNS.len()) / 2 {
        0 => {
            // Mix the allocation number into each word even above 16 GiB.
            let key = (chunk as u32).wrapping_mul(0x9e3779b9);
            for (i, word) in words.iter_mut().enumerate() {
                *word = (i as u32).wrapping_add(key) ^ mask;
            }
        }
        1 => words.fill(0xaaaa_aaaa ^ mask),
        _ => words.fill(mask),
    }
}

impl MemoryTest {
    pub fn new(uuid: &str) -> Result<Self> {
        Ok(Self {
            stream: open_stream(uuid)?,
            chunks: vec![],
            expected: vec![0; WORDS],
            actual: vec![0; WORDS],
        })
    }

    pub fn allocate_chunk(&mut self) -> Result<()> {
        self.chunks.push(DeviceBuffer::zeroed(&self.stream, WORDS)?);
        Ok(())
    }

    pub fn write(&mut self, chunk: usize, pass: usize) -> Result<()> {
        pattern(&mut self.expected, chunk, pass);
        self.chunks[chunk].copy_from_host(&self.stream, &self.expected)?;
        Ok(())
    }

    pub fn verify(&mut self, chunk: usize, pass: usize) -> Result<()> {
        pattern(&mut self.expected, chunk, pass);
        self.chunks[chunk].copy_to_host(&self.stream, &mut self.actual)?;
        if self.expected != self.actual {
            if let Some(i) = self
                .expected
                .iter()
                .zip(&self.actual)
                .position(|(a, b)| a != b)
            {
                return Err(format!(
                    "VRAM mismatch during {} at logical byte {} (expected {:#010x}, read {:#010x})",
                    PATTERNS[pass % PATTERNS.len()],
                    (chunk * WORDS + i) * 4,
                    self.expected[i],
                    self.actual[i]
                )
                .into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capability_matches_bundled_ptx() {
        assert!(include_str!("../kernels.ptx").contains(".target sm_70"));
        assert!(check_capability(6, 1).is_err());
        assert!(check_capability(7, 0).is_ok());
        assert!(check_capability(12, 0).is_ok());
    }

    #[test]
    fn patterns_invert_and_distinguish_chunks() {
        for p in [0, 2, 4] {
            let mut a = [0; 8];
            let mut b = [0; 8];
            pattern(&mut a, 0, p);
            pattern(&mut b, 0, p + 1);
            assert_eq!(a, b.map(|v| !v));
            if p == 0 {
                pattern(&mut b, 512, p);
                assert_ne!(a, b);
                assert_ne!(a[0], a[1]);
            }
        }
    }
}
