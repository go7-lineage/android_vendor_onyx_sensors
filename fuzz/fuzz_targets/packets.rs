//! Packets of sensor core service

use libfuzzer_sys::arbitrary::{self, Arbitrary};
use protobuf::{Message as _, MessageField};
use ssc::client::Packet;
use ssc::msg::{self, SUID_LOOKUP, Suid, id};
use ssc::qmi::{self, Kind};
use ssc::{accel, orient};
use ssc_proto::sns;

pub const SENSOR: Suid = Suid { low: 1, high: 2 };

#[derive(Arbitrary, Debug)]
pub enum DataType {
    Accel,
    Orientation,
    Other(String),
}

#[derive(Arbitrary, Debug)]
pub enum Step {
    Response { txn: Option<u16>, result: u16 },
    Report(Sender, Vec<Event>),
    Datagram(Vec<u8>),
    Gone,
}

#[derive(Arbitrary, Debug)]
pub enum Sender {
    Sensor,
    Lookup,
    Other(u64, u64),
}

#[derive(Arbitrary, Debug)]
pub struct Event {
    pub timestamp: u64,
    pub body: Body,
}

#[derive(Arbitrary, Debug)]
pub enum Body {
    Suids(DataType, Vec<(u64, u64)>),
    Attributes(Vec<u8>),
    Sample(Vec<f32>, u64),
    Orientation(i64),
    Error(u64),
    Other(u32, Vec<u8>),
}

impl DataType {
    pub fn name(&self) -> &str {
        match self {
            Self::Accel => accel::DATA_TYPE,
            Self::Orientation => orient::DATA_TYPE,
            Self::Other(name) => name,
        }
    }
}

impl Event {
    fn encode(self) -> sns::client_event::Event {
        let (msg_id, payload) = match self.body {
            Body::Suids(data_type, suids) => (
                id::SUID_EVENT,
                sns::SuidEvent {
                    data_type: Some(data_type.name().into()),
                    suid: suids.into_iter().map(|(low, high)| Suid { low, high }.into()).collect(),
                    ..Default::default()
                }
                .write_to_bytes(),
            ),
            Body::Attributes(payload) => (id::ATTR_EVENT, Ok(payload)),
            Body::Sample(data, status) => (
                id::SENSOR_EVENT,
                sns::SensorEvent {
                    data,
                    status: Some(status),
                    ..Default::default()
                }
                .write_to_bytes(),
            ),
            Body::Orientation(state) => (
                id::DEVICE_ORIENT_EVENT,
                sns::DeviceOrientEvent {
                    state: Some(state),
                    ..Default::default()
                }
                .write_to_bytes(),
            ),
            Body::Error(error) => (
                id::ERROR_EVENT,
                sns::ErrorEvent {
                    error: Some(error),
                    ..Default::default()
                }
                .write_to_bytes(),
            ),
            Body::Other(msg_id, payload) => (msg_id, Ok(payload)),
        };
        sns::client_event::Event {
            msg_id: Some(msg_id),
            timestamp: Some(self.timestamp),
            payload: Some(payload.unwrap_or_default()),
            ..Default::default()
        }
    }
}

impl Step {
    pub fn packet(self, pending: u16) -> Packet {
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

pub fn txn(request: &[u8]) -> u16 {
    let txn = qmi::decode(request)
        .ok()
        .filter(|message| (message.kind, message.id) == (Kind::Request, msg::CONTROL))
        .map(|message| message.txn);
    assert!(txn.is_some_and(|txn| txn != 0), "sent {request:?}");
    txn.unwrap_or_default()
}
