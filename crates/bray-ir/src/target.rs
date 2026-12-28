use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use bray_base::StableDigestHasher;
use bray_runtime_interface::RuntimeAbiVersion;
use bray_target::{TargetIdentity, TargetMachineProperties, TargetProfile};

/// Target contract that affects MIR representation and operation selection.
///
/// Every MIR unit and every key of generated code has one, so they share it.
#[derive(Clone, Debug)]
pub struct MirTargetContract(Arc<MirTargetData>);

#[derive(Debug)]
struct MirTargetData {
    profile: TargetProfile,
    runtime_abi: RuntimeAbiVersion,
    compatibility_digest: [u8; 32],
}

impl MirTargetContract {
    /// Creates the target contract for one MIR unit.
    pub fn new(profile: TargetProfile, runtime_abi: RuntimeAbiVersion) -> Self {
        let mut digest = StableDigestHasher::new();

        // Persisted MIR identity retains the original v1 domain separator.
        digest.write(b"bray.mir-target-facts.v1");
        profile.hash_platform(&mut digest);
        runtime_abi.hash(&mut digest);

        Self(Arc::new(MirTargetData {
            profile,
            runtime_abi,
            compatibility_digest: digest.finalize(),
        }))
    }

    /// Returns the exact compilation target identity.
    pub fn identity(&self) -> &TargetIdentity {
        self.0.profile.identity()
    }

    /// Returns the target machine properties used by lowering.
    pub fn machine(&self) -> &TargetMachineProperties {
        self.0.profile.machine()
    }

    /// Returns the selected language-level target profile.
    pub fn profile(&self) -> &TargetProfile {
        &self.0.profile
    }

    /// Returns the selected private runtime ABI version.
    pub fn runtime_abi(&self) -> RuntimeAbiVersion {
        self.0.runtime_abi
    }

    /// Returns a stable identity for every target property that can affect MIR.
    ///
    /// The CPU is not one of them, so a package built for an older CPU keeps its identity.
    pub fn compatibility_digest(&self) -> [u8; 32] {
        self.0.compatibility_digest
    }
}

impl PartialEq for MirTargetContract {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for MirTargetContract {}

impl Hash for MirTargetContract {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Every key of generated code hashes its target, and a profile is long. The digest covers all but the CPU.
        state.write(&self.0.compatibility_digest);
        self.0.profile.cpu().hash(state);
    }
}

impl Ord for MirTargetContract {
    fn cmp(&self, other: &Self) -> Ordering {
        if Arc::ptr_eq(&self.0, &other.0) {
            return Ordering::Equal;
        }

        (&self.0.profile, self.0.runtime_abi).cmp(&(&other.0.profile, other.0.runtime_abi))
    }
}

impl PartialOrd for MirTargetContract {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use bray_runtime_interface::RuntimeAbiVersion;
    use bray_target::{BuildTarget, NativeTarget, TargetCpu};

    use super::MirTargetContract;

    #[test]
    fn compatibility_identity_covers_target_profile_and_runtime_abi() {
        let profile = bray_target::test_support::test_target_profile();
        let baseline = MirTargetContract::new(profile.clone(), RuntimeAbiVersion::new(1, 0));
        let different_abi = MirTargetContract::new(profile, RuntimeAbiVersion::new(1, 1));

        let different_target =
            MirTargetContract::new(NativeTarget::X86_64WindowsMsvc.profile(), RuntimeAbiVersion::new(1, 0));

        assert_ne!(baseline.compatibility_digest(), different_abi.compatibility_digest());

        assert_ne!(baseline.compatibility_digest(), different_target.compatibility_digest());
    }

    #[test]
    fn compatibility_identity_is_equal_for_every_cpu_of_a_target() {
        let contract = |cpu| {
            let target = BuildTarget::try_new(NativeTarget::X86_64LinuxGnu, cpu).expect("x86 CPUs must be selectable");

            MirTargetContract::new(target.profile(), RuntimeAbiVersion::new(1, 0))
        };

        let oldest = contract(TargetCpu::X86_64);
        let newer = contract(TargetCpu::X86_64V3);

        assert_ne!(oldest, newer);
        assert_eq!(oldest.compatibility_digest(), newer.compatibility_digest());
    }
}
