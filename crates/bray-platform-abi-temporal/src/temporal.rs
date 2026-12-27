use bray_platform_abi_support::{MemoryRegion, disjoint, native_platform_export};
use bray_runtime_abi::{
    NativePlatformStatus, NativePlatformTemporalObservation, NativePlatformTemporalResolution, NativePlatformText,
};

#[expect(unsafe_code, reason = "the pinned C++ temporal provider is called only through validated fixed-layout values")]
unsafe extern "C" {
    fn bray_temporal_zone_load(name: *const u8, length: u64, handle: *mut u64) -> u32;
    fn bray_temporal_zone_local(handle: *mut u64) -> u32;
    fn bray_temporal_zone_name(handle: u64, destination: *mut u8, capacity: u64, written_or_required: *mut u64) -> u32;
    fn bray_temporal_observe(
        zone: u64,
        seconds: i64,
        observation: *mut NativePlatformTemporalObservation,
        abbreviation: *mut u8,
        capacity: u64,
        written_or_required: *mut u64,
    ) -> u32;
    fn bray_temporal_resolve(
        zone: u64,
        local_seconds: i64,
        resolution: *mut NativePlatformTemporalResolution,
    ) -> u32;
}

native_platform_export! {
    #[expect(
        clippy::not_unsafe_ptr_arg_deref,
        reason = "the native ABI supplies caller-owned storage whose address ranges are checked before access"
    )]
    pub extern "C" fn bray_platform_time_zone_load(
        name: NativePlatformText,
        handle: *mut u64,
        outcome: *mut u32,
    ) -> NativePlatformStatus {
        let Ok(length) = usize::try_from(name.length()) else {
            return NativePlatformStatus::INVALID_INPUT;
        };

        let Some(name_region) = MemoryRegion::read(name.address(), length) else {
            return NativePlatformStatus::INVALID_INPUT;
        };

        let Some(handle_region) = MemoryRegion::write(handle) else {
            return NativePlatformStatus::INVALID_INPUT;
        };

        let Some(outcome_region) = MemoryRegion::write(outcome) else {
            return NativePlatformStatus::INVALID_INPUT;
        };

        if !disjoint(&[name_region, handle_region, outcome_region]) {
            return NativePlatformStatus::INVALID_INPUT;
        }

        unsafe {
            handle.write(0);
            outcome.write(bray_temporal_zone_load(
                name.address(),
                name.length(),
                handle,
            ));
        }

        NativePlatformStatus::SUCCESS
    }
}

native_platform_export! {
    #[expect(
        clippy::not_unsafe_ptr_arg_deref,
        reason = "the native ABI supplies caller-owned storage whose address ranges are checked before access"
    )]
    pub extern "C" fn bray_platform_time_zone_local(
        handle: *mut u64,
        outcome: *mut u32,
    ) -> NativePlatformStatus {
        let Some(handle_region) = MemoryRegion::write(handle) else {
            return NativePlatformStatus::INVALID_INPUT;
        };

        let Some(outcome_region) = MemoryRegion::write(outcome) else {
            return NativePlatformStatus::INVALID_INPUT;
        };

        if handle_region.overlaps(outcome_region) {
            return NativePlatformStatus::INVALID_INPUT;
        }

        unsafe {
            handle.write(0);
            outcome.write(bray_temporal_zone_local(handle));
        }

        NativePlatformStatus::SUCCESS
    }
}

native_platform_export! {
    #[expect(
        clippy::not_unsafe_ptr_arg_deref,
        reason = "the native ABI supplies caller-owned storage whose address ranges are checked before access"
    )]
    pub extern "C" fn bray_platform_time_zone_name(
        handle: u64,
        destination: *mut u8,
        capacity: u64,
        written_or_required: *mut u64,
        outcome: *mut u32,
    ) -> NativePlatformStatus {
        let Some(regions) = variable_output_regions(destination, capacity, written_or_required, outcome)
        else {
            return NativePlatformStatus::INVALID_INPUT;
        };

        if !disjoint(&regions) {
            return NativePlatformStatus::INVALID_INPUT;
        }

        unsafe {
            written_or_required.write(0);
            outcome.write(bray_temporal_zone_name(
                handle,
                destination,
                capacity,
                written_or_required,
            ));
        }

        NativePlatformStatus::SUCCESS
    }
}

native_platform_export! {
    #[expect(
        clippy::not_unsafe_ptr_arg_deref,
        reason = "the native ABI supplies caller-owned storage whose address ranges are checked before access"
    )]
    pub extern "C" fn bray_platform_time_observe(
        zone: u64,
        seconds: i64,
        observation: *mut NativePlatformTemporalObservation,
        abbreviation: *mut u8,
        capacity: u64,
        written_or_required: *mut u64,
        outcome: *mut u32,
    ) -> NativePlatformStatus {
        let Some(observation_region) = MemoryRegion::write(observation) else {
            return NativePlatformStatus::INVALID_INPUT;
        };

        let Some(variable_regions) =
            variable_output_regions(abbreviation, capacity, written_or_required, outcome)
        else {
            return NativePlatformStatus::INVALID_INPUT;
        };

        if variable_regions
            .iter()
            .any(|region| observation_region.overlaps(*region))
            || !disjoint(&variable_regions)
        {
            return NativePlatformStatus::INVALID_INPUT;
        }

        unsafe {
            observation.write(NativePlatformTemporalObservation::default());
            written_or_required.write(0);
            outcome.write(bray_temporal_observe(
                zone,
                seconds,
                observation,
                abbreviation,
                capacity,
                written_or_required,
            ));
        }

        NativePlatformStatus::SUCCESS
    }
}

native_platform_export! {
    #[expect(
        clippy::not_unsafe_ptr_arg_deref,
        reason = "the native ABI supplies caller-owned storage whose address ranges are checked before access"
    )]
    pub extern "C" fn bray_platform_time_resolve(
        zone: u64,
        local_seconds: i64,
        resolution: *mut NativePlatformTemporalResolution,
        outcome: *mut u32,
    ) -> NativePlatformStatus {
        let Some(resolution_region) = MemoryRegion::write(resolution) else {
            return NativePlatformStatus::INVALID_INPUT;
        };

        let Some(outcome_region) = MemoryRegion::write(outcome) else {
            return NativePlatformStatus::INVALID_INPUT;
        };

        if resolution_region.overlaps(outcome_region) {
            return NativePlatformStatus::INVALID_INPUT;
        }

        unsafe {
            resolution.write(NativePlatformTemporalResolution::default());
            outcome.write(bray_temporal_resolve(
                zone,
                local_seconds,
                resolution,
            ));
        }

        NativePlatformStatus::SUCCESS
    }
}

fn variable_output_regions(
    destination: *mut u8,
    capacity: u64,
    written_or_required: *mut u64,
    outcome: *mut u32,
) -> Option<[MemoryRegion; 3]> {
    let capacity = usize::try_from(capacity).ok()?;
    let destination = MemoryRegion::read(destination, capacity)?;
    let written_or_required = MemoryRegion::write(written_or_required)?;
    let outcome = MemoryRegion::write(outcome)?;

    Some([destination, written_or_required, outcome])
}
