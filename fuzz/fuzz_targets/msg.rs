//! Protobuf payload through every sensor core decoder
#![no_main]

use libfuzzer_sys::fuzz_target;
use ssc::msg;

fuzz_target!(|payload: &[u8]| {
    let _ = msg::decode_report(payload);
    let _ = msg::decode_suid_event(payload);
    let _ = msg::decode_sample(payload);
    let _ = msg::decode_device_orient(payload);
    let _ = msg::decode_physical_config(payload);
    let _ = msg::decode_error(payload);
    for attribute in msg::decode_attributes(payload).unwrap_or_default() {
        let _ = format!("{} {:?}", attribute.name(), attribute.values);
        for value in attribute.values {
            let _ = value.to_string();
        }
    }
});
