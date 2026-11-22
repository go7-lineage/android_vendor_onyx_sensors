//! Device orientation sensor

/// Sensor core data type
pub const DATA_TYPE: &str = "device_orient";
/// Handle in HAL's sensor list
pub const HANDLE: i32 = 2;
/// The `NAME` attribute
pub const NAME: &str = "Device Orientation";
/// The `VENDOR` attribute
pub const VENDOR: &str = "qualcomm";
/// The `VERSION` attribute
pub const VERSION: i32 = 1;
/// Maximum value (rotated 90 degrees clockwise)
pub const MAX_RANGE: f32 = 3.0;
/// One whole quarter turn
pub const RESOLUTION: f32 = 1.0;
/// The `ACTIVE_CURRENT` attribute
pub const POWER_MA: f32 = 0.025;

/// Android's value for `sns_device_orient_event_type`:
/// - -1 is unknown
/// - 0 is upright
/// - 1 is turned 90° counterclockwise
/// - 2 is upside down
/// - 3 is turned 90° clockwise
#[must_use]
pub fn rotation(state: i64) -> Option<u8> {
    u8::try_from(state).ok().filter(|r| *r <= 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_and_other_states_are_none() {
        assert_eq!([-1, 4, i64::MIN, i64::MAX].map(rotation), [None; 4]);
    }
}
