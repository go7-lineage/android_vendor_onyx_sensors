//! QMI datagram
#![no_main]

use libfuzzer_sys::fuzz_target;
use ssc::{msg, qmi};

fuzz_target!(|datagram: &[u8]| {
    let Ok(message) = qmi::decode(datagram) else {
        return;
    };
    let _ = msg::control_response(&message);
    let _ = msg::report_data(&message).and_then(msg::decode_report);
    let Ok(items) = (0..=u8::MAX)
        .map(|item| Ok(message.item(item)?.map(|value| (item, value))))
        .collect::<ssc::Result<Vec<_>>>()
    else {
        return;
    };
    let items: Vec<(u8, &[u8])> = items.into_iter().flatten().collect();
    let encoded = qmi::encode(message.kind, message.txn, message.id, &items).unwrap_or_default();
    let again = qmi::decode(&encoded);
    assert!(
        again.is_ok_and(|again| {
            (again.kind, again.txn, again.id) == (message.kind, message.txn, message.id)
                && items
                    .iter()
                    .all(|&(item, value)| again.item(item).is_ok_and(|same| same == Some(value)))
        }),
        "{encoded:?} from {datagram:?}"
    );
});
