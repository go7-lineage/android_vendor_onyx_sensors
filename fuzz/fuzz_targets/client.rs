//! Client calls against any sequence of packets from the service
#![no_main]

mod packets;

use libfuzzer_sys::arbitrary::{self, Arbitrary};
use libfuzzer_sys::fuzz_target;
use packets::{DataType, SENSOR, Step};
use ssc::client::{Client, Packet, Transport};
use std::time::Duration;
use std::vec::IntoIter;

const TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Arbitrary, Debug)]
enum Call {
    Find(DataType),
    Attributes,
    Enable(f32),
    EnableOnChange,
    Disable,
    WaitEvent(u32),
    NextReport,
}

struct Service {
    steps: IntoIter<Step>,
    pending: u16,
}

impl Transport for Service {
    fn send(&mut self, request: &[u8]) -> ssc::Result<()> {
        self.pending = packets::txn(request);
        Ok(())
    }

    fn recv(&mut self, _: Duration) -> ssc::Result<Option<Packet>> {
        Ok(self.steps.next().map(|step| step.packet(self.pending)))
    }
}

fuzz_target!(|input: (Vec<Call>, Vec<Step>)| {
    let (calls, steps) = input;
    let mut client = Client::new(Service {
        steps: steps.into_iter(),
        pending: 0,
    });
    for call in calls {
        match call {
            Call::Find(data_type) => {
                let found = client.find(data_type.name(), TIMEOUT);
                assert!(!found.is_ok_and(|suids| suids.is_empty()));
            }
            Call::Attributes => drop(client.attributes(SENSOR, TIMEOUT)),
            Call::Enable(rate_hz) => drop(client.enable(SENSOR, rate_hz, TIMEOUT)),
            Call::EnableOnChange => drop(client.enable_on_change(SENSOR, TIMEOUT)),
            Call::Disable => drop(client.disable(SENSOR, TIMEOUT)),
            Call::WaitEvent(msg_id) => drop(client.wait_event(SENSOR, msg_id, TIMEOUT)),
            Call::NextReport => drop(client.next_report(TIMEOUT)),
        }
    }
});
