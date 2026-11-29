//! Run-time detection of the vector kernels this machine can use.

#[cfg(feature = "std")]
use std::sync::OnceLock;

/// The vector features available at run time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SimdCaps {
    /// SSE 4.1, available on every x86-64 machine since 2008.
    pub sse41: bool,
    /// AVX2.
    pub avx2: bool,
    /// AVX-512 foundation.
    pub avx512f: bool,
    /// ARM NEON, available on every AArch64 machine.
    pub neon: bool,
}

impl SimdCaps {
    /// Probes the processor once.
    ///
    /// With the `std` feature the answer comes from run-time detection; without
    /// it, only features the compiler was told to target are reported, which is
    /// the best a bare-metal build can do.
    #[allow(unused_mut)]
    pub fn detect() -> Self {
        let mut caps = Self::default();

        #[cfg(all(feature = "std", any(target_arch = "x86_64", target_arch = "x86")))]
        detect_x86(&mut caps);

        #[cfg(all(feature = "std", target_arch = "aarch64"))]
        detect_aarch64(&mut caps);

        #[cfg(not(feature = "std"))]
        {
            caps.sse41 = cfg!(target_feature = "sse4.1");
            caps.avx2 = cfg!(target_feature = "avx2");
            caps.avx512f = cfg!(target_feature = "avx512f");
            caps.neon = cfg!(target_feature = "neon") || cfg!(target_arch = "aarch64");
        }

        caps
    }

    /// The fastest path this machine can run, as a short name.
    pub fn name(&self) -> &'static str {
        if self.avx512f {
            "avx512"
        } else if self.avx2 {
            "avx2"
        } else if self.neon {
            "neon"
        } else if self.sse41 {
            "sse41"
        } else {
            "scalar"
        }
    }

    /// Whether a wide (256-bit or wider) path is available.
    pub fn has_wide(&self) -> bool {
        self.avx2 || self.avx512f || self.neon
    }
}

#[cfg(all(feature = "std", any(target_arch = "x86_64", target_arch = "x86")))]
fn detect_x86(caps: &mut SimdCaps) {
    caps.sse41 = std::is_x86_feature_detected!("sse4.1");
    caps.avx2 = std::is_x86_feature_detected!("avx2");
    caps.avx512f = std::is_x86_feature_detected!("avx512f");
}

#[cfg(all(feature = "std", target_arch = "aarch64"))]
fn detect_aarch64(caps: &mut SimdCaps) {
    caps.neon = std::arch::is_aarch64_feature_detected!("neon");
}

/// The capabilities of this machine.
///
/// With the `std` feature the probe runs once per process and is cached;
/// without it there is nothing to cache.
pub fn simd_capabilities() -> SimdCaps {
    #[cfg(feature = "std")]
    {
        static CAPS: OnceLock<SimdCaps> = OnceLock::new();

        *CAPS.get_or_init(SimdCaps::detect)
    }

    #[cfg(not(feature = "std"))]
    {
        SimdCaps::detect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detection_is_stable() {
        assert_eq!(simd_capabilities(), simd_capabilities());
    }

    #[test]
    fn x86_64_always_has_sse41() {
        #[cfg(target_arch = "x86_64")]
        assert!(simd_capabilities().sse41);

        #[cfg(target_arch = "aarch64")]
        assert!(simd_capabilities().neon);
    }

    #[test]
    fn names_the_fastest_path() {
        let caps = SimdCaps {
            avx2: true,
            avx512f: false,
            ..SimdCaps::default()
        };

        assert_eq!(caps.name(), "avx2");
        assert!(caps.has_wide());
        assert_eq!(SimdCaps::default().name(), "scalar");
    }
}
