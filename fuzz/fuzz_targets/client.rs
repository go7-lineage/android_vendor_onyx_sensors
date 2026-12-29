//! Client calls against any sequence of packets from the service
#![no_main]

use libfuzzer_sys::arbitrary::{self, Arbitrary};
use libfuzzer_sys::fuzz_target;
use protobuf::{Message as _, MessageField};
use ssc::accel;
use ssc::client::{Client, Packet, Transport};
use ssc::msg::{self, SUID_LOOKUP, Suid, id};
use ssc::qmi::{self, Kind};
use ssc_proto::sns;
use std::time::Duration;
use std::vec::IntoIter;

const SENSOR: Suid = Suid { low: 1, high: 2 };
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

#[derive(Arbitrary, Debug)]
enum DataType {
    Accel,
    Other(String),
}

#[derive(Arbitrary, Debug)]
enum Step {
    Response { txn: Option<u16>, result: u16 },
    Report(Sender, Vec<Event>),
    Datagram(Vec<u8>),
    Gone,
}

#[derive(Arbitrary, Debug)]
enum Sender {
    Sensor,
    Lookup,
    Other(u64, u64),
}

#[derive(Arbitrary, Debug)]
enum Event {
    Suids(DataType, Vec<(u64, u64)>),
    Attributes(Vec<u8>),
    Other(u32, Vec<u8>),
}

impl DataType {
    fn name(&self) -> &str {
        match self {
            Self::Accel => accel::DATA_TYPE,
            Self::Other(name) => name,
        }
    }
}

impl Event {
    fn encode(self) -> sns::client_event::Event {
        let (msg_id, payload) = match self {
            Self::Suids(data_type, suids) => (
                id::SUID_EVENT,
                sns::SuidEvent {
                    data_type: Some(data_type.name().into()),
                    suid: suids.into_iter().map(|(low, high)| Suid { low, high }.into()).collect(),
                    ..Default::default()
                }
                .write_to_bytes()
                .unwrap_or_default(),
            ),
            Self::Attributes(payload) => (id::ATTR_EVENT, payload),
            Self::Other(msg_id, payload) => (msg_id, payload),
        };
        sns::client_event::Event {
            msg_id: Some(msg_id),
            payload: Some(payload),
            ..Default::default()
        }
    }
}

impl Step {
    fn packet(self, pending: u16) -> Packet {
        let datagram = match self {
            Self::Response { txn, result } => qmi::encode(
                Kind::Response,
                txn.unwrap_or(pending),
                msg::CONTROL,
                &[(0x02, &[result.to_le_bytes(), [0; 2]].concat()), (0x10, &[0; 8])],
            ),
            Self::Report(sender, events) => {
                let suid = match sender {
                    Sender::Sensor => SENSOR,
                    Sender::Lookup => SUID_LOOKUP,
                    Sender::Other(low, high) => Suid { low, high },
                };
                let report = sns::ClientEvent {
                    suid: MessageField::some(suid.into()),
                    events: events.into_iter().map(Event::encode).collect(),
                    ..Default::default()
                }
                .write_to_bytes()
                .unwrap_or_default();
                let len = qmi::len16(report.len()).unwrap_or_default().to_le_bytes();
                qmi::encode(
                    Kind::Indication,
                    0,
                    msg::REPORT_LARGE,
                    &[(0x02, &[&len[..], &report].concat())],
                )
            }
            Self::Datagram(datagram) => Ok(datagram),
            Self::Gone => return Packet::Gone,
        };
        Packet::Qmi(datagram.unwrap_or_default())
    }
}

struct Service {
    steps: IntoIter<Step>,
    pending: u16,
}

impl Transport for Service {
    fn send(&mut self, request: &[u8]) -> ssc::Result<()> {
        let txn = qmi::decode(request)
            .ok()
            .filter(|message| (message.kind, message.id) == (Kind::Request, msg::CONTROL))
            .map(|message| message.txn);
        assert!(txn.is_some_and(|txn| txn != 0), "sent {request:?}");
        self.pending = txn.unwrap_or_default();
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
