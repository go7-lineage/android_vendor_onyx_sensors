//! Sensor core client

use crate::error::{Error, Result};
use crate::msg::{self, Attr, Event, Report, SUID_LOOKUP, Suid, id};
use crate::qmi::{self, Kind};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Packets that transport receives
#[derive(Debug)]
pub enum Packet {
    /// QMI message from service
    Qmi(Vec<u8>),
    /// Service went away
    Gone,
}

/// Datagram link to sensor core service
pub trait Transport {
    /// Sends one QMI message to service
    ///
    /// # Errors
    /// Socket errors
    fn send(&mut self, msg: &[u8]) -> Result<()>;

    /// Next packet from service, waiting at most `timeout`. `None` on timeout
    ///
    /// # Errors
    /// Socket errors
    fn recv(&mut self, timeout: Duration) -> Result<Option<Packet>>;
}

enum Incoming {
    Response { txn: u16, client_id: Result<u64> },
    Report,
    Other,
}

/// Sensor core client over `T`
#[derive(Debug)]
pub struct Client<T> {
    transport: T,
    txn: u16,
    reports: VecDeque<Report>,
}

impl<T: Transport> Client<T> {
    /// Client over `transport`
    pub const fn new(transport: T) -> Self {
        Self {
            transport,
            txn: 0,
            reports: VecDeque::new(),
        }
    }

    /// Send `msg_id` with `payload` to `suid`. Returns client id from response
    ///
    /// # Errors
    /// - [`Error::Timeout`]: no response arrived within `timeout`
    /// - [`Error::Qmi`]: the sensor core answered with a failure result
    /// - [`Error::ServiceGone`]: the sensor core service disappeared while waiting
    /// - [`Error::Io`]: sending or receiving on the socket failed
    /// - [`Error::Malformed`]: a packet received while waiting didn't parse, or `payload` is too large to send
    pub fn request(&mut self, suid: Suid, msg_id: u32, payload: &[u8], timeout: Duration) -> Result<u64> {
        self.txn = match self.txn.wrapping_add(1) {
            0 => 1,
            txn => txn,
        };
        let txn = self.txn;
        self.transport
            .send(&msg::control(txn, &msg::client_request(suid, msg_id, payload)?)?)?;
        let start = Instant::now();
        loop {
            match self.receive(timeout.saturating_sub(start.elapsed()))? {
                None => return Err(Error::Timeout),
                Some(Incoming::Response { txn: t, client_id }) if t == txn => return client_id,
                Some(_) => {}
            }
        }
    }

    /// Next report, waiting at most `timeout`. `None` on timeout
    ///
    /// # Errors
    /// - [`Error::ServiceGone`]: sensor core service disappeared while waiting
    /// - [`Error::Io`]: receiving on the socket failed
    /// - [`Error::Malformed`]: a packet received while waiting didn't parse
    pub fn next_report(&mut self, timeout: Duration) -> Result<Option<Report>> {
        let start = Instant::now();
        loop {
            if let Some(report) = self.reports.pop_front() {
                return Ok(Some(report));
            }
            if self.receive(timeout.saturating_sub(start.elapsed()))?.is_none() {
                return Ok(None);
            }
        }
    }

    /// First event `msg_id` from `suid`. Reports in between are dropped
    ///
    /// # Errors
    /// - [`Error::Timeout`]: no such event arrived within `timeout`
    /// - [`Error::ServiceGone`]: sensor core service disappeared while waiting
    /// - [`Error::Io`]: receiving on the socket failed
    /// - [`Error::Malformed`]: a packet received while waiting didn't parse
    pub fn wait_event(&mut self, suid: Suid, msg_id: u32, timeout: Duration) -> Result<Event> {
        let start = Instant::now();
        loop {
            let Some(report) = self.next_report(timeout.saturating_sub(start.elapsed()))? else {
                return Err(Error::Timeout);
            };
            if report.suid != suid {
                continue;
            }
            if let Some(event) = report.events.into_iter().find(|e| e.msg_id == msg_id) {
                return Ok(event);
            }
        }
    }

    /// Sensors of `data_type` accel, default one first
    ///
    /// # Errors
    /// - [`Error::NotFound`]: sensor core answered that it has no sensor of this type (yet?)
    /// - [`Error::Timeout`]: no response to the lookup, or no answer for this type, within `timeout`
    /// - [`Error::Qmi`]: sensor core answered the lookup with a failure result
    /// - [`Error::ServiceGone`]: sensor core service disappeared while waiting
    /// - [`Error::Io`]: sending or receiving on the socket failed
    /// - [`Error::Malformed`]: a packet received while waiting didn't parse
    pub fn find(&mut self, data_type: &str, timeout: Duration) -> Result<Vec<Suid>> {
        let start = Instant::now();
        let _ = self.request(SUID_LOOKUP, id::SUID_REQ, &msg::suid_request(data_type)?, timeout)?;
        loop {
            let event = self.wait_event(SUID_LOOKUP, id::SUID_EVENT, timeout.saturating_sub(start.elapsed()))?;
            let event = msg::decode_suid_event(&event.payload)?;
            if event.data_type == data_type {
                return if event.suids.is_empty() {
                    Err(Error::NotFound)
                } else {
                    Ok(event.suids)
                };
            }
        }
    }

    /// Attributes of `suid`
    ///
    /// # Errors
    /// - [`Error::Timeout`]: no response to the request (or no attribute event) within `timeout`
    /// - [`Error::Qmi`]: sensor core answered the request with a failure result
    /// - [`Error::ServiceGone`]: sensor core service disappeared while waiting
    /// - [`Error::Io`]: sending or receiving on the socket failed
    /// - [`Error::Malformed`]: a packet received while waiting (or the attribute event itself) didn't parse
    pub fn attributes(&mut self, suid: Suid, timeout: Duration) -> Result<Vec<Attr>> {
        let start = Instant::now();
        let _ = self.request(suid, id::ATTR_REQ, &[], timeout)?;
        let event = self.wait_event(suid, id::ATTR_EVENT, timeout.saturating_sub(start.elapsed()))?;
        msg::decode_attributes(&event.payload)
    }

    /// Starts streaming `suid` at `rate_hz`
    ///
    /// # Errors
    /// - [`Error::Timeout`]: no response arrived within `timeout`
    /// - [`Error::Qmi`]: sensor core answered with a failure result
    /// - [`Error::ServiceGone`]: sensor core service disappeared while waiting
    /// - [`Error::Io`]: sending or receiving on the socket failed
    /// - [`Error::Malformed`]: a packet received while waiting didn't parse
    pub fn enable(&mut self, suid: Suid, rate_hz: f32, timeout: Duration) -> Result<()> {
        self.request(suid, id::SENSOR_CONFIG, &msg::sensor_config(rate_hz)?, timeout)
            .map(drop)
    }

    /// Enable on-change sensor `suid`, report when its state changes
    ///
    /// # Errors
    /// - [`Error::Timeout`]: no response arrived within `timeout`
    /// - [`Error::Qmi`]: sensor core answered with a failure result
    /// - [`Error::ServiceGone`]: sensor core service disappeared while waiting
    /// - [`Error::Io`]: sending or receiving on the socket failed
    /// - [`Error::Malformed`]: a packet received while waiting didn't parse
    pub fn enable_on_change(&mut self, suid: Suid, timeout: Duration) -> Result<()> {
        self.request(suid, id::ON_CHANGE_CONFIG, &[], timeout).map(drop)
    }

    /// Stop streaming `suid` and its on-change reports
    ///
    /// # Errors
    /// - [`Error::Timeout`]: no response arrived within `timeout`
    /// - [`Error::Qmi`]: sensor core answered with a failure result
    /// - [`Error::ServiceGone`]: sensor core service disappeared while waiting
    /// - [`Error::Io`]: sending or receiving on the socket failed
    /// - [`Error::Malformed`]: a packet received while waiting didn't parse
    pub fn disable(&mut self, suid: Suid, timeout: Duration) -> Result<()> {
        self.request(suid, id::DISABLE_REQ, &[], timeout).map(drop)
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Incoming>> {
        let Some(packet) = self.transport.recv(timeout)? else {
            return Ok(None);
        };
        let Packet::Qmi(bytes) = packet else {
            return Err(Error::ServiceGone);
        };
        let message = qmi::decode(&bytes)?;
        Ok(Some(match (message.kind, message.id) {
            (Kind::Response, msg::CONTROL) => Incoming::Response {
                txn: message.txn,
                client_id: msg::control_response(&message),
            },
            (Kind::Indication, msg::REPORT_SMALL | msg::REPORT_LARGE) => {
                self.reports.push_back(msg::decode_report(msg::report_data(&message)?)?);
                Incoming::Report
            }
            _ => Incoming::Other,
        }))
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub use qrtr_link::Qrtr;

#[cfg(any(target_os = "linux", target_os = "android"))]
mod qrtr_link {
    use super::{Packet, Transport};
    use crate::error::{Error, Result};
    use crate::msg;
    use crate::qrtr::{self, Notice, PORT_CTRL, Server, Socket};
    use std::time::{Duration, Instant};

    /// Sensor core over QRTR
    #[derive(Debug)]
    pub struct Qrtr {
        sock: Socket,
        server: Server,
        buf: Vec<u8>,
    }

    impl Qrtr {
        /// Look up the sensor core service and talk to its first instance
        ///
        /// # Errors
        /// - [`Error::NotFound`]: name service lists no sensor core service (DSP isn't up yet?)
        /// - [`Error::Timeout`]: name service didn't finish its list within `timeout`
        /// - [`Error::Io`]: opening the QRTR socket failed, or sending or receiving on it did
        /// - [`Error::Malformed`]: a packet from the name service didn't parse
        pub fn connect(timeout: Duration) -> Result<Self> {
            let sock = Socket::open()?;
            let server = qrtr::lookup(&sock, msg::SERVICE, timeout)?
                .into_iter()
                .next()
                .ok_or(Error::NotFound)?;
            Ok(Self {
                sock,
                server,
                buf: vec![0; 65536],
            })
        }

        /// The service instance in use
        #[must_use]
        pub const fn server(&self) -> Server {
            self.server
        }
    }

    impl Transport for Qrtr {
        fn send(&mut self, msg: &[u8]) -> Result<()> {
            Ok(self.sock.send_to(msg, self.server.addr)?)
        }

        fn recv(&mut self, timeout: Duration) -> Result<Option<Packet>> {
            let start = Instant::now();
            loop {
                let Some((len, from)) = self
                    .sock
                    .recv_from(&mut self.buf, timeout.saturating_sub(start.elapsed()))?
                else {
                    return Ok(None);
                };
                let data = self.buf.get(..len).unwrap_or_default();
                if from.port == PORT_CTRL {
                    if let Notice::Gone(server) = qrtr::decode_notice(data)?
                        && server.addr == self.server.addr
                    {
                        return Ok(Some(Packet::Gone));
                    }
                } else if from == self.server.addr {
                    return Ok(Some(Packet::Qmi(data.to_vec())));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{ACCEL, name_attribute, report, response, suid_event};

    #[derive(Default)]
    struct Fake {
        sent: Vec<Vec<u8>>,
        incoming: VecDeque<Packet>,
    }

    impl Transport for Fake {
        fn send(&mut self, msg: &[u8]) -> Result<()> {
            self.sent.push(msg.to_vec());
            Ok(())
        }

        fn recv(&mut self, _timeout: Duration) -> Result<Option<Packet>> {
            Ok(self.incoming.pop_front())
        }
    }

    const SENSOR: Suid = ACCEL;
    const T: Duration = Duration::from_millis(10);

    fn client(incoming: Vec<Packet>) -> Client<Fake> {
        Client::new(Fake {
            sent: Vec::new(),
            incoming: incoming.into(),
        })
    }

    #[test]
    fn request_waits_for_its_own_transaction() {
        let mut c = client(vec![
            response(5, 0, 1),
            report(SENSOR, &[(1025, &[])]),
            response(1, 0, 77),
        ]);
        assert_eq!(c.request(SENSOR, id::SENSOR_CONFIG, &[], T).unwrap(), 77);
        let sent = c.transport.sent.first().unwrap();
        let sent = qmi::decode(sent).unwrap();
        assert_eq!((sent.kind, sent.txn, sent.id), (Kind::Request, 1, msg::CONTROL));
        let queued = c.next_report(T).unwrap().unwrap();
        assert_eq!((queued.suid, queued.events.first().unwrap().msg_id), (SENSOR, 1025));
        assert!(c.next_report(T).unwrap().is_none());
    }

    #[test]
    fn transaction_ids_skip_zero() {
        let mut c = client(Vec::new());
        c.txn = u16::MAX;
        assert!(matches!(
            c.request(SENSOR, id::DISABLE_REQ, &[], T),
            Err(Error::Timeout)
        ));
        assert_eq!(c.txn, 1);
    }

    #[test]
    fn failed_result_is_qmi_error() {
        let mut c = client(vec![response(1, 1, 0)]);
        assert!(matches!(
            c.request(SENSOR, id::DISABLE_REQ, &[], T),
            Err(Error::Qmi { result: 1, .. })
        ));
    }

    #[test]
    fn service_gone_ends_request() {
        let mut c = client(vec![Packet::Gone]);
        assert!(matches!(c.enable(SENSOR, 10.0, T), Err(Error::ServiceGone)));
    }

    #[test]
    fn on_change_enable_sends_empty_on_change_config() {
        let mut c = client(vec![response(1, 0, 3)]);
        c.enable_on_change(SENSOR, T).unwrap();
        let sent = qmi::decode(c.transport.sent.first().unwrap()).unwrap();
        let data = sent.item(0x01).unwrap().unwrap();
        assert_eq!(
            data.get(2..).unwrap(),
            msg::client_request(SENSOR, id::ON_CHANGE_CONFIG, &[])
                .unwrap()
                .as_slice()
        );
    }

    #[test]
    fn find_returns_suids_of_its_data_type() {
        let other = suid_event("gyro", &[]);
        let accel = suid_event("accel", &[SENSOR]);
        let mut c = client(vec![
            response(1, 0, 3),
            report(SENSOR, &[(id::SUID_EVENT, &accel)]),
            report(SUID_LOOKUP, &[(id::SUID_EVENT, &other)]),
            report(SUID_LOOKUP, &[(id::SUID_EVENT, &accel)]),
        ]);
        assert_eq!(c.find("accel", T).unwrap(), [SENSOR]);
    }

    #[test]
    fn find_without_sensors_is_not_found() {
        let none = suid_event("accel", &[]);
        let mut c = client(vec![response(1, 0, 3), report(SUID_LOOKUP, &[(id::SUID_EVENT, &none)])]);
        assert!(matches!(c.find("accel", T), Err(Error::NotFound)));
    }

    #[test]
    fn attributes_come_from_attribute_event() {
        let event = name_attribute("lsm6dst");
        let mut c = client(vec![
            response(1, 0, 3),
            report(SENSOR, &[(id::SENSOR_EVENT, &[]), (id::ATTR_EVENT, &event)]),
        ]);
        let attrs = c.attributes(SENSOR, T).unwrap();
        assert_eq!(attrs.first().unwrap().name(), "NAME");
        assert_eq!(attrs.first().unwrap().values, [msg::AttrValue::Str("lsm6dst".into())]);
    }
}
