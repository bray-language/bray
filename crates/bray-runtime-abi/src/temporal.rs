/// Fixed-layout result of observing one absolute timestamp.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct NativePlatformTemporalObservation {
    offset_seconds: i32,
    daylight: u32,
}

impl NativePlatformTemporalObservation {
    /// Returns the observed UTC offset in seconds.
    pub const fn offset_seconds(self) -> i32 {
        self.offset_seconds
    }

    /// Returns whether daylight-saving time applies.
    pub const fn is_daylight_saving(self) -> bool {
        self.daylight == 1
    }
}

/// Fixed-layout result of resolving one local date-time.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct NativePlatformTemporalResolution {
    kind: u32,
    reserved: u32,
    first_seconds: i64,
    second_seconds: i64,
}

impl NativePlatformTemporalResolution {
    /// Returns the encoded local-time resolution kind.
    pub const fn kind(self) -> u32 {
        self.kind
    }

    /// Returns the first candidate's whole Unix seconds, or the moment of the change for a skipped time.
    pub const fn first_seconds(self) -> i64 {
        self.first_seconds
    }

    /// Returns the second candidate's whole Unix seconds, or the moment of the change for a skipped time.
    pub const fn second_seconds(self) -> i64 {
        self.second_seconds
    }
}

#[cfg(test)]
mod tests {
    use super::{NativePlatformTemporalObservation, NativePlatformTemporalResolution};

    #[test]
    fn temporal_records_have_the_native_abi_layout() {
        assert_abi_layout!(NativePlatformTemporalObservation, size: 8, align: 4, fields: {
            offset_seconds: 0,
            daylight: 4,
        });

        assert_abi_layout!(NativePlatformTemporalResolution, size: 24, align: 8, fields: {
            kind: 0,
            reserved: 4,
            first_seconds: 8,
            second_seconds: 16,
        });
    }
}
