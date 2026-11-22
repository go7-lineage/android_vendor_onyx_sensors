//! Sensor core packets and fake sensor core service for tests

use crate::client::{Packet, Transport};
use crate::error::{Error, Result};
use crate::msg::{self, SUID_LOOKUP, Suid, id};
use crate::qmi::{self, Kind};
use protobuf::{Message as _, MessageField};
use ssc_proto::sns;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

pub const ACCEL: Suid = Suid { low: 1, high: 2 };
pub const ORIENT: Suid = Suid { low: 3, high: 4 };

pub fn response(txn: u16, result: u16, client_id: u64) -> Packet {
    Packet::Qmi(
        qmi::encode(
            Kind::Response,
            txn,
            msg::CONTROL,
            &[
                (0x02, &[result.to_le_bytes(), [0, 0]].concat()),
                (0x10, &client_id.to_le_bytes()),
            ],
        )
        .unwrap(),
    )
}

pub fn report(suid: Suid, events: &[(u32, &[u8])]) -> Packet {
    let events: Vec<(u32, u64, &[u8])> = events.iter().map(|&(msg_id, payload)| (msg_id, 42, payload)).collect();
    report_at(suid, &events)
}

pub fn report_at(suid: Suid, events: &[(u32, u64, &[u8])]) -> Packet {
    let report = sns::ClientEvent {
        suid: MessageField::some(suid.into()),
        events: events
            .iter()
            .map(|(msg_id, tick, payload)| sns::client_event::Event {
                msg_id: Some(*msg_id),
                timestamp: Some(*tick),
                payload: Some(payload.to_vec()),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
    .write_to_bytes()
    .unwrap();
    let data = [&u16::try_from(report.len()).unwrap().to_le_bytes()[..], &report].concat();
    Packet::Qmi(
        qmi::encode(
            Kind::Indication,
            0,
            msg::REPORT_LARGE,
            &[(0x01, &9u64.to_le_bytes()), (0x02, &data)],
        )
        .unwrap(),
    )
}

pub fn sample(data: &[f32], status: u64) -> Vec<u8> {
    sns::SensorEvent {
        data: data.to_vec(),
        status: Some(status),
        ..Default::default()
    }
    .write_to_bytes()
    .unwrap()
}

pub fn suid_event(data_type: &str, suids: &[Suid]) -> Vec<u8> {
    sns::SuidEvent {
        data_type: Some(data_type.as_bytes().to_vec()),
        suid: suids.iter().map(|s| (*s).into()).collect(),
        ..Default::default()
    }
    .write_to_bytes()
    .unwrap()
}

/// Sensor core service
#[derive(Debug, Default)]
pub struct Service {
    pub ready: bool,
    pub refuse: u32,
    pub reject: Option<u32>,
    pub requests: Vec<(Suid, u32, Vec<u8>)>,
    pub incoming: VecDeque<Packet>,
    pub waits: Vec<Duration>,
}

impl Service {
    pub fn shared(ready: bool) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            ready,
            ..Self::default()
        }))
    }

    pub fn requests_of(&self, msg_id: u32) -> Vec<Vec<u8>> {
        self.requests
            .iter()
            .filter(|(_, m, _)| *m == msg_id)
            .map(|(_, _, payload)| payload.clone())
            .collect()
    }
}

/// A link to a [`Service`]
#[derive(Debug)]
pub struct Link(pub Rc<RefCell<Service>>);

impl Link {
    /// New link, unless the service still refuses connections
    pub fn connect(service: &Rc<RefCell<Service>>) -> Result<Self> {
        let mut s = service.borrow_mut();
        if s.refuse > 0 {
            s.refuse = s.refuse.saturating_sub(1);
            return Err(Error::NotFound);
        }
        Ok(Self(Rc::clone(service)))
    }
}

impl Transport for Link {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        let message = qmi::decode(bytes)?;
        let data = message.item(0x01)?.unwrap();
        let (suid, msg_id, payload) = parse_request(&data[2..]);
        let mut s = self.0.borrow_mut();
        let result = u16::from(s.reject == Some(msg_id));
        s.incoming.push_back(response(message.txn, result, 3));
        if msg_id == id::SUID_REQ {
            let data_type = suid_request_type(&payload);
            let suids: &[Suid] = match (s.ready, data_type.as_str()) {
                (true, "accel") => &[ACCEL],
                (true, "device_orient") => &[ORIENT],
                _ => &[],
            };
            s.incoming
                .push_back(report(SUID_LOOKUP, &[(id::SUID_EVENT, &suid_event(&data_type, suids))]));
        }
        s.requests.push((suid, msg_id, payload));
        Ok(())
    }

    fn recv(&mut self, timeout: Duration) -> Result<Option<Packet>> {
        let mut s = self.0.borrow_mut();
        s.waits.push(timeout);
        Ok(s.incoming.pop_front())
    }
}

fn suid_request_type(payload: &[u8]) -> String {
    sns::SuidRequest::parse_from_bytes(payload)
        .unwrap()
        .data_type()
        .to_owned()
}

pub fn orientation(state: i64) -> Vec<u8> {
    sns::DeviceOrientEvent {
        state: Some(state),
        ..Default::default()
    }
    .write_to_bytes()
    .unwrap()
}

pub fn error(code: u64) -> Vec<u8> {
    sns::ErrorEvent {
        error: Some(code),
        ..Default::default()
    }
    .write_to_bytes()
    .unwrap()
}

pub fn name_attribute(name: &str) -> Vec<u8> {
    sns::AttrEvent {
        attributes: vec![sns::Attr {
            attr_id: Some(0),
            value: MessageField::some(sns::AttrValue {
                values: vec![sns::AttrValueData {
                    str: Some(name.as_bytes().to_vec()),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    }
    .write_to_bytes()
    .unwrap()
}

fn parse_request(request: &[u8]) -> (Suid, u32, Vec<u8>) {
    let request = sns::ClientRequest::parse_from_bytes(request).unwrap();
    let suid = Suid::from(request.suid.as_ref().unwrap());
    (suid, request.msg_id(), request.request.payload().to_vec())
}
