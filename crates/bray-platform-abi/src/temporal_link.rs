// Retain the temporal provider's exported ABI symbols in this static library.
use bray_platform_abi_temporal as _;

#[cfg(test)]
mod tests {
    use bray_runtime_abi::{
        NativePlatformStatus, NativePlatformTemporalObservation, NativePlatformTemporalResolution, NativePlatformText,
    };

    use bray_platform_abi_temporal::{
        bray_platform_time_observe, bray_platform_time_resolve, bray_platform_time_zone_load,
        bray_platform_time_zone_name,
    };

    #[test]
    fn named_zones_use_pinned_aliases_and_classify_transitions() {
        let zone = load_zone("US/Eastern");
        let mut required = 0;
        let mut outcome = 0;

        assert_eq!(
            bray_platform_time_zone_name(zone, std::ptr::null_mut(), 0, &mut required, &mut outcome,),
            NativePlatformStatus::SUCCESS
        );

        assert_eq!(outcome, 6);

        let mut name = vec![0_u8; required as usize];

        assert_eq!(
            bray_platform_time_zone_name(zone, name.as_mut_ptr(), name.len() as u64, &mut required, &mut outcome,),
            NativePlatformStatus::SUCCESS
        );

        assert_eq!(outcome, 0);
        assert_eq!(name, b"America/New_York");

        let (observation, abbreviation) = observe(zone, 1_710_054_000);

        assert_eq!(observation.offset_seconds(), -14_400);
        assert!(observation.is_daylight_saving());
        assert_eq!(abbreviation, b"EDT");

        let (summer, abbreviation) = observe(zone, 1_719_835_200);

        assert_eq!(summer.offset_seconds(), -14_400);
        assert!(summer.is_daylight_saving());
        assert_eq!(abbreviation, b"EDT");

        let repeated = resolve(zone, 1_730_597_400);

        assert_eq!(repeated.kind(), 1);
        assert_eq!(repeated.first_seconds(), 1_730_611_800);
        assert_eq!(repeated.second_seconds(), 1_730_615_400);

        let skipped = resolve(zone, 1_710_037_800);

        assert_eq!(skipped.kind(), 2);
        assert_eq!(skipped.first_seconds(), 1_710_054_000);
        assert_eq!(skipped.second_seconds(), 1_710_054_000);
        assert_eq!(load_zone("America/New_York"), zone);
    }

    fn load_zone(name: &str) -> u64 {
        let mut handle = 0;
        let mut outcome = 0;

        assert_eq!(
            bray_platform_time_zone_load(
                NativePlatformText::new(name.as_ptr(), name.len() as u64),
                &mut handle,
                &mut outcome,
            ),
            NativePlatformStatus::SUCCESS
        );

        assert_eq!(outcome, 0);
        assert_ne!(handle, 0);

        handle
    }

    fn resolve(zone: u64, local_seconds: i64) -> NativePlatformTemporalResolution {
        let mut resolution = NativePlatformTemporalResolution::default();
        let mut outcome = 0;

        assert_eq!(
            bray_platform_time_resolve(zone, local_seconds, &mut resolution, &mut outcome),
            NativePlatformStatus::SUCCESS
        );

        assert_eq!(outcome, 0);

        resolution
    }

    fn observe(zone: u64, seconds: i64) -> (NativePlatformTemporalObservation, Vec<u8>) {
        let mut observation = NativePlatformTemporalObservation::default();
        let mut required = 0;
        let mut outcome = 0;

        assert_eq!(
            bray_platform_time_observe(
                zone,
                seconds,
                &mut observation,
                std::ptr::null_mut(),
                0,
                &mut required,
                &mut outcome,
            ),
            NativePlatformStatus::SUCCESS
        );

        assert_eq!(outcome, 6);

        let mut abbreviation = vec![0_u8; required as usize];

        assert_eq!(
            bray_platform_time_observe(
                zone,
                seconds,
                &mut observation,
                abbreviation.as_mut_ptr(),
                abbreviation.len() as u64,
                &mut required,
                &mut outcome,
            ),
            NativePlatformStatus::SUCCESS
        );

        assert_eq!(outcome, 0);

        abbreviation.truncate(required as usize);

        (observation, abbreviation)
    }
}
