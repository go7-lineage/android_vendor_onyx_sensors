//! Control packet from QRTR name service
#![no_main]

use libfuzzer_sys::fuzz_target;
use ssc::qrtr;

fuzz_target!(|packet: &[u8]| {
    let _ = qrtr::decode_notice(packet);
});
