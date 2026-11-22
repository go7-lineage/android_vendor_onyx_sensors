//! HAL's side of the sensor core

use crate::backoff::Backoff;
use crate::client::{Client, Transport};
use crate::clock::Now;
use crate::error::{Error, Result};
use crate::msg::{self, Report, Suid, id};
use crate::{accel, orient};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

/// Worker sensor type
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Accelerometer
    Accel,
    /// Device orientation
    Orientation,
}

impl Kind {
    /// Sensor core data type
    #[must_use]
    pub const fn data_type(self) -> &'static str {
        match self {
            Self::Accel => accel::DATA_TYPE,
            Self::Orientation => orient::DATA_TYPE,
        }
    }

    /// Handle in HAL's sensor list
    #[must_use]
    pub const fn handle(self) -> i32 {
        match self {
            Self::Accel => accel::HANDLE,
            Self::Orientation => orient::HANDLE,
        }
    }

    fn config(self, request: Request) -> Option<Config> {
        request.active.then(|| match self {
            Self::Accel => Config::Rate(accel::rate_hz(request.period_ns)),
            Self::Orientation => Config::OnChange,
        })
    }
}

/// How a sensor is enabled
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Config {
    /// Streaming rate in Hz
    Rate(u16),
    /// Reporting changes
    OnChange,
}

/// What the HAL asks for
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Request {
    /// Sensor wanted
    pub active: bool,
    /// Sampling period in ns
    pub period_ns: i64,
}

/// Single accelerometer sample
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// `CLOCK_BOOTTIME` in ns
    pub timestamp_ns: i64,
    /// m/(s**2)
    pub x: f32,
    /// m/(s**2)
    pub y: f32,
    /// m/(s**2)
    pub z: f32,
    /// Android `SensorStatus`
    pub status: i8,
}

/// Device orientation change
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Orientation {
    /// `CLOCK_BOOTTIME` in ns
    pub timestamp_ns: i64,
    /// Quarter turns counterclockwise from upright, 0 to 3
    pub rotation: u8,
}

/// Sensor report
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reading {
    /// An accelerometer sample
    Acceleration(Sample),
    /// A device orientation change
    Orientation(Orientation),
}

/// HAL event queue
pub trait Sink {
    /// New readings of one sensor, oldest first
    fn readings(&mut self, readings: &[Reading]);
    /// Flush of sensor `handle` is done
    fn flush_complete(&mut self, handle: i32);
}

/// Worker env
pub trait Env {
    /// Link to sensor core
    type Link: Transport;

    /// Opens a link to sensor core
    ///
    /// # Errors
    /// - [`Error::NotFound`]: sensor core service isn't registered yet (DSP still starting?)
    /// - [`Error::Timeout`]: name service didn't finish its answer in time
    /// - [`Error::Io`]: opening the socket failed, or sending or receiving did
    /// - [`Error::Malformed`]: a packet from the name service didn't parse
    fn connect(&mut self) -> Result<Self::Link>;

    /// Reads the counter and `CLOCK_BOOTTIME`
    ///
    /// # Errors
    /// - Clock errors?
    fn now(&mut self) -> Result<Now>;

    /// Something log-line-worthy happened
    fn note(&mut self, note: &Note<'_>);
}

/// Worker log note
#[derive(Debug)]
pub enum Note<'a> {
    /// Linked to sensor core
    Connected(Suid),
    /// No link yet
    ConnectFailed(&'a Error, Duration),
    /// Link broke
    Lost(&'a Error, Duration),
    /// Sensor enabled
    Enabled(Config),
    /// Sensor disabled
    Stopped,
    /// Event doesn't decode
    BadEvent(&'a Error),
    /// Sensor core sent this `sns_std_error`
    SensorError(u64),
    /// Device orientation sensor reports -1
    NoRotation(i64),
}

/// From binder threads to worker
#[derive(Debug)]
pub enum Command<S> {
    /// What the HAL wants now
    Request(Request),
    /// Give flush-complete to sink after the readings so far
    Flush,
    /// New sink from `ISensors.initialize`
    Sink(S),
}

/// Timeouts and retry delays
#[derive(Debug, Clone)]
pub struct Timing {
    /// Each request to sensor core
    pub request: Duration,
    /// Longest wait for readings of a streaming sensor before commands are looked at again
    pub poll: Duration,
    /// The same for an on-change sensor (which can go hours without any reports)
    pub on_change_poll: Duration,
    /// Delay between attempts to link
    pub backoff: Backoff,
}

impl Timing {
    /// HAL timing
    pub const HAL: Self = Self {
        request: Duration::from_secs(5),
        poll: Duration::from_millis(200),
        on_change_poll: Duration::from_secs(5),
        backoff: Backoff::new(Duration::from_secs(1), Duration::from_secs(30)),
    };
}

struct Link<T> {
    client: Client<T>,
    suid: Suid,
    config: Option<Config>,
}

/// Runs one sensor's link to sensor core
pub struct Worker<E: Env, S> {
    env: E,
    kind: Kind,
    timing: Timing,
    sink: Option<S>,
    request: Request,
    renew: bool,
    link: Option<Link<E::Link>>,
    retry_at: Instant,
}

impl<E: Env, S: Sink> Worker<E, S> {
    /// Worker for the sensor `kind` that tries to link right away
    pub fn new(env: E, kind: Kind, timing: Timing) -> Self {
        Self {
            env,
            kind,
            timing,
            sink: None,
            request: Request::default(),
            renew: false,
            link: None,
            retry_at: Instant::now(),
        }
    }

    /// Step until every sender of `commands` is gone
    pub fn run(mut self, commands: &Receiver<Command<S>>) {
        while self.step(commands) {}
    }

    /// Wait for readings or commands, then link if due and apply the request.
    /// `false` once every sender of `commands` is gone
    pub fn step(&mut self, commands: &Receiver<Command<S>>) -> bool {
        if !self.wait(commands) {
            return false;
        }
        self.connect_if_due();
        self.apply();
        true
    }

    fn wait(&mut self, commands: &Receiver<Command<S>>) -> bool {
        let first = if self.link.as_ref().is_some_and(|l| l.config.is_some()) {
            self.read();
            match commands.try_recv() {
                Ok(c) => Some(c),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return false,
            }
        } else if self.link.is_some() {
            let Ok(c) = commands.recv() else {
                return false;
            };
            Some(c)
        } else {
            match commands.recv_timeout(self.retry_at.saturating_duration_since(Instant::now())) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return false,
            }
        };
        let Some(first) = first else {
            return true;
        };
        self.handle(first);
        loop {
            match commands.try_recv() {
                Ok(c) => self.handle(c),
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
    }

    fn handle(&mut self, command: Command<S>) {
        match command {
            Command::Request(request) => {
                self.renew |= self.request.active && !request.active;
                self.request = request;
            }
            Command::Flush => {
                if let Some(sink) = &mut self.sink {
                    sink.flush_complete(self.kind.handle());
                }
            }
            Command::Sink(sink) => {
                self.sink = Some(sink);
                self.renew = true;
            }
        }
    }

    fn connect_if_due(&mut self) {
        if self.link.is_some() || Instant::now() < self.retry_at {
            return;
        }
        match self.open() {
            Ok(link) => {
                self.env.note(&Note::Connected(link.suid));
                self.link = Some(link);
            }
            Err(e) => {
                let delay = self.retry_later();
                self.env.note(&Note::ConnectFailed(&e, delay));
            }
        }
    }

    fn open(&mut self) -> Result<Link<E::Link>> {
        let mut client = Client::new(self.env.connect()?);
        let suid = *client
            .find(self.kind.data_type(), self.timing.request)?
            .first()
            .ok_or(Error::NotFound)?;
        Ok(Link {
            client,
            suid,
            config: None,
        })
    }

    fn retry_later(&mut self) -> Duration {
        let delay = self.timing.backoff.next_delay();
        let now = Instant::now();
        self.retry_at = now.checked_add(delay).unwrap_or(now);
        delay
    }

    fn apply(&mut self) {
        let renew = std::mem::take(&mut self.renew);
        let Some(link) = &mut self.link else {
            return;
        };
        let want = self.kind.config(self.request);
        if renew && want == link.config && want == Some(Config::OnChange) {
            match link.client.disable(link.suid, self.timing.request) {
                Ok(()) => link.config = None,
                Err(e) => return self.lose(&e),
            }
        }
        if want == link.config {
            self.timing.backoff.reset();
            return;
        }
        let done = match want {
            Some(config) if link.config.is_none() => {
                drain(&mut link.client).and_then(|()| enable(&mut link.client, link.suid, config, self.timing.request))
            }
            Some(config) => enable(&mut link.client, link.suid, config, self.timing.request),
            None => link.client.disable(link.suid, self.timing.request),
        };
        match done {
            Ok(()) => {
                link.config = want;
                self.timing.backoff.reset();
                self.env.note(&want.map_or(Note::Stopped, Note::Enabled));
            }
            Err(e) => self.lose(&e),
        }
    }

    fn lose(&mut self, error: &Error) {
        self.link = None;
        let delay = self.retry_later();
        self.env.note(&Note::Lost(error, delay));
    }

    fn read(&mut self) {
        let Some(link) = &mut self.link else {
            return;
        };
        let poll = match self.kind {
            Kind::Accel => self.timing.poll,
            Kind::Orientation => self.timing.on_change_poll,
        };
        match link.client.next_report(poll) {
            Ok(Some(report)) if report.suid == link.suid => self.deliver(&report),
            Ok(_) => {}
            Err(e) => self.lose(&e),
        }
    }

    fn deliver(&mut self, report: &Report) {
        let now = match self.env.now() {
            Ok(now) => now,
            Err(e) => return self.env.note(&Note::BadEvent(&e)),
        };
        let mut readings = Vec::with_capacity(report.events.len());
        for event in &report.events {
            match (self.kind, event.msg_id) {
                (Kind::Accel, id::SENSOR_EVENT) => match sample(event, &now) {
                    Ok(s) => readings.push(Reading::Acceleration(s)),
                    Err(e) => self.env.note(&Note::BadEvent(&e)),
                },
                (Kind::Orientation, id::DEVICE_ORIENT_EVENT) => match orientation(event, &now) {
                    Ok(Ok(o)) => readings.push(Reading::Orientation(o)),
                    Ok(Err(state)) => self.env.note(&Note::NoRotation(state)),
                    Err(e) => self.env.note(&Note::BadEvent(&e)),
                },
                (_, id::ERROR_EVENT) => match msg::decode_error(&event.payload) {
                    Ok(code) => self.env.note(&Note::SensorError(code)),
                    Err(e) => self.env.note(&Note::BadEvent(&e)),
                },
                _ => {}
            }
        }
        if let Some(sink) = &mut self.sink
            && !readings.is_empty()
        {
            sink.readings(&readings);
        }
    }
}

fn enable<T: Transport>(client: &mut Client<T>, suid: Suid, config: Config, timeout: Duration) -> Result<()> {
    match config {
        Config::Rate(hz) => client.enable(suid, f32::from(hz), timeout),
        Config::OnChange => client.enable_on_change(suid, timeout),
    }
}

fn drain<T: Transport>(client: &mut Client<T>) -> Result<()> {
    while client.next_report(Duration::ZERO)?.is_some() {}
    Ok(())
}

fn sample(event: &msg::Event, now: &Now) -> Result<Sample> {
    let decoded = msg::decode_sample(&event.payload)?;
    let &[x, y, z] = decoded.data.as_slice() else {
        return Err(Error::Malformed("accel sample"));
    };
    let timestamp_ns = now
        .boottime_of(event.timestamp)
        .ok_or(Error::Malformed("sample timestamp"))?;
    Ok(Sample {
        timestamp_ns,
        x,
        y,
        z,
        status: accel::status(decoded.status),
    })
}

fn orientation(event: &msg::Event, now: &Now) -> Result<core::result::Result<Orientation, i64>> {
    let state = msg::decode_device_orient(&event.payload)?;
    let Some(rotation) = orient::rotation(state) else {
        return Ok(Err(state));
    };
    let timestamp_ns = now
        .boottime_of(event.timestamp)
        .ok_or(Error::Malformed("orientation timestamp"))?;
    Ok(Ok(Orientation { timestamp_ns, rotation }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, ACCEL, ORIENT, Service, report_at};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::mpsc::{Sender, channel};

    const FAST: Timing = Timing {
        request: Duration::from_millis(10),
        poll: Duration::from_millis(1),
        on_change_poll: Duration::from_secs(1),
        backoff: Backoff::new(Duration::from_millis(1), Duration::from_millis(4)),
    };

    const NOW: Now = Now {
        tick: 19_200_000,
        boottime_ns: 5_000_000_000,
        freq: 19_200_000,
    };

    struct FakeEnv {
        service: Rc<RefCell<Service>>,
        notes: Rc<RefCell<Vec<String>>>,
    }

    impl Env for FakeEnv {
        type Link = testutil::Link;

        fn connect(&mut self) -> Result<testutil::Link> {
            testutil::Link::connect(&self.service)
        }

        fn now(&mut self) -> Result<Now> {
            Ok(NOW)
        }

        fn note(&mut self, note: &Note<'_>) {
            self.notes.borrow_mut().push(format!("{note:?}"));
        }
    }

    #[derive(Debug, PartialEq)]
    enum Out {
        Readings(Vec<Reading>),
        Flush(i32),
    }

    struct FakeSink(Rc<RefCell<Vec<Out>>>);

    impl Sink for FakeSink {
        fn readings(&mut self, readings: &[Reading]) {
            self.0.borrow_mut().push(Out::Readings(readings.to_vec()));
        }

        fn flush_complete(&mut self, handle: i32) {
            self.0.borrow_mut().push(Out::Flush(handle));
        }
    }

    struct Rig {
        worker: Worker<FakeEnv, FakeSink>,
        tx: Sender<Command<FakeSink>>,
        rx: Receiver<Command<FakeSink>>,
        service: Rc<RefCell<Service>>,
        notes: Rc<RefCell<Vec<String>>>,
        out: Rc<RefCell<Vec<Out>>>,
    }

    impl Rig {
        fn new(ready: bool) -> Self {
            Self::of(Kind::Accel, ready)
        }

        fn of(kind: Kind, ready: bool) -> Self {
            let service = Service::shared(ready);
            let notes = Rc::new(RefCell::new(Vec::new()));
            let env = FakeEnv {
                service: Rc::clone(&service),
                notes: Rc::clone(&notes),
            };
            let (tx, rx) = channel();
            let out = Rc::new(RefCell::new(Vec::new()));
            tx.send(Command::Sink(FakeSink(Rc::clone(&out)))).unwrap();
            Self {
                worker: Worker::new(env, kind, FAST),
                tx,
                rx,
                service,
                notes,
                out,
            }
        }

        fn send(&self, command: Command<FakeSink>) {
            self.tx.send(command).unwrap();
        }

        fn request(&self, active: bool, period_ns: i64) {
            self.send(Command::Request(Request { active, period_ns }));
        }

        fn step(&mut self) {
            assert!(self.worker.step(&self.rx));
        }

        fn configs(&self) -> Vec<Vec<u8>> {
            self.service.borrow().requests_of(id::SENSOR_CONFIG)
        }

        fn sent(&self) -> Vec<u32> {
            self.service.borrow().requests.iter().map(|(_, m, _)| *m).collect()
        }

        fn push(&self, tick: u64, payload: &[u8]) {
            self.service
                .borrow_mut()
                .incoming
                .push_back(report_at(ACCEL, &[(id::SENSOR_EVENT, tick, payload)]));
        }

        fn push_orientation(&self, tick: u64, state: i64) {
            self.service.borrow_mut().incoming.push_back(report_at(
                ORIENT,
                &[(id::DEVICE_ORIENT_EVENT, tick, &testutil::orientation(state))],
            ));
        }

        fn streaming(ready: bool, period_ns: i64) -> Self {
            let mut rig = Self::new(ready);
            rig.request(true, period_ns);
            rig.step();
            rig
        }

        fn orienting() -> Self {
            let mut rig = Self::of(Kind::Orientation, true);
            rig.request(true, 200_000_000);
            rig.step();
            rig
        }
    }

    fn config(hz: f32) -> Vec<u8> {
        msg::sensor_config(hz).unwrap()
    }

    #[test]
    fn link_once_service_appears_with_growing_delays() {
        let mut rig = Rig::new(true);
        rig.service.borrow_mut().refuse = 3;
        for _ in 0..4 {
            rig.step();
        }
        assert_eq!(
            *rig.notes.borrow(),
            [
                "ConnectFailed(NotFound, 1ms)",
                "ConnectFailed(NotFound, 2ms)",
                "ConnectFailed(NotFound, 4ms)",
                "Connected(Suid { low: 1, high: 2 })",
            ]
        );
    }

    #[test]
    fn no_accelerometer_yet_is_failed_attempt() {
        let mut rig = Rig::new(false);
        rig.step();
        assert_eq!(*rig.notes.borrow(), ["ConnectFailed(NotFound, 1ms)"]);
        rig.service.borrow_mut().ready = true;
        rig.step();
        assert_eq!(
            rig.notes.borrow().last().unwrap(),
            "Connected(Suid { low: 1, high: 2 })"
        );
    }

    #[test]
    fn request_made_before_link_is_applied_on_link() {
        let rig = Rig::streaming(true, 20_000_000);
        assert_eq!(rig.configs(), [config(50.0)]);
        assert_eq!(rig.notes.borrow().last().unwrap(), "Enabled(Rate(50))");
    }

    #[test]
    fn samples_reach_sink_with_boot_times() {
        let mut rig = Rig::streaming(true, 20_000_000);
        rig.push(19_199_808, &testutil::sample(&[0.0, 9.75, -0.2], 3));
        rig.step();
        assert_eq!(
            *rig.out.borrow(),
            [Out::Readings(vec![Reading::Acceleration(Sample {
                timestamp_ns: 4_999_990_000,
                x: 0.0,
                y: 9.75,
                z: -0.2,
                status: 3,
            })])]
        );
    }

    #[test]
    fn other_sensors_and_events_are_not_readings() {
        let mut rig = Rig::streaming(true, 20_000_000);
        let other = Suid { low: 7, high: 7 };
        let s = testutil::sample(&[1.0, 2.0, 3.0], 3);
        rig.service
            .borrow_mut()
            .incoming
            .push_back(report_at(other, &[(id::SENSOR_EVENT, 1, &s)]));
        rig.service
            .borrow_mut()
            .incoming
            .push_back(report_at(ACCEL, &[(id::PHYSICAL_CONFIG_EVENT, 1, &[])]));
        rig.step();
        rig.step();
        assert!(rig.out.borrow().is_empty());
    }

    #[test]
    fn short_sample_is_noted_and_dropped() {
        let mut rig = Rig::streaming(true, 20_000_000);
        rig.push(1, &testutil::sample(&[1.0, 2.0], 3));
        rig.step();
        assert!(rig.out.borrow().is_empty());
        assert_eq!(
            rig.notes.borrow().last().unwrap(),
            "BadEvent(Malformed(\"accel sample\"))"
        );
    }

    #[test]
    fn sensor_core_errors_are_noted() {
        let mut rig = Rig::streaming(true, 20_000_000);
        let error = testutil::error(5);
        rig.service
            .borrow_mut()
            .incoming
            .push_back(report_at(ACCEL, &[(id::ERROR_EVENT, 1, &error)]));
        rig.step();
        assert_eq!(rig.notes.borrow().last().unwrap(), "SensorError(5)");
    }

    #[test]
    fn new_rate_reconfigures_and_same_rate_does_not() {
        let mut rig = Rig::streaming(true, 20_000_000);
        rig.request(true, 20_100_000);
        rig.step();
        rig.request(true, 10_000_000);
        rig.step();
        assert_eq!(rig.configs(), [config(50.0), config(100.0)]);
    }

    #[test]
    fn deactivating_disables_once() {
        let mut rig = Rig::streaming(true, 20_000_000);
        rig.request(false, 20_000_000);
        rig.step();
        rig.request(false, 10_000_000);
        rig.step();
        assert_eq!(rig.service.borrow().requests_of(id::DISABLE_REQ).len(), 1);
        assert_eq!(rig.notes.borrow().last().unwrap(), "Stopped");
    }

    #[test]
    fn flush_follows_samples_before_it() {
        let mut rig = Rig::streaming(true, 20_000_000);
        rig.push(19_200_000, &testutil::sample(&[0.0, 0.0, 9.8], 3));
        rig.send(Command::Flush);
        rig.step();
        let out = rig.out.borrow();
        assert!(matches!(out.as_slice(), [Out::Readings(_), Out::Flush(accel::HANDLE)]));
    }

    #[test]
    fn flush_completes_without_link() {
        let mut rig = Rig::new(false);
        rig.send(Command::Flush);
        rig.step();
        assert_eq!(*rig.out.borrow(), [Out::Flush(accel::HANDLE)]);
    }

    #[test]
    fn new_sink_gets_samples_after_it() {
        let mut rig = Rig::streaming(true, 20_000_000);
        let second = Rc::new(RefCell::new(Vec::new()));
        rig.send(Command::Sink(FakeSink(Rc::clone(&second))));
        rig.step();
        rig.push(19_200_000, &testutil::sample(&[0.0, 0.0, 9.8], 3));
        rig.step();
        assert!(rig.out.borrow().is_empty());
        assert_eq!(second.borrow().len(), 1);
    }

    #[test]
    fn losing_service_links_again_and_restreams() {
        let mut rig = Rig::streaming(true, 20_000_000);
        rig.service.borrow_mut().incoming.push_back(crate::client::Packet::Gone);
        rig.step();
        assert_eq!(rig.notes.borrow().last().unwrap(), "Lost(ServiceGone, 1ms)");
        rig.step();
        assert_eq!(rig.service.borrow().requests_of(id::SUID_REQ).len(), 2);
        assert_eq!(rig.configs(), [config(50.0), config(50.0)]);
    }

    #[test]
    fn rejected_request_drops_link_and_links_again() {
        let mut rig = Rig::new(true);
        rig.service.borrow_mut().reject = Some(id::SENSOR_CONFIG);
        rig.request(true, 20_000_000);
        rig.step();
        assert_eq!(
            rig.notes.borrow().last().unwrap(),
            "Lost(Qmi { result: 1, error: 0 }, 1ms)"
        );
        rig.service.borrow_mut().reject = None;
        rig.step();
        assert_eq!(rig.service.borrow().requests_of(id::SUID_REQ).len(), 2);
        assert_eq!(rig.configs(), [config(50.0), config(50.0)]);
        assert_eq!(rig.notes.borrow().last().unwrap(), "Enabled(Rate(50))");
    }

    #[test]
    fn request_that_keeps_failing_is_retried_with_growing_delays() {
        let mut rig = Rig::new(true);
        rig.service.borrow_mut().reject = Some(id::SENSOR_CONFIG);
        rig.request(true, 20_000_000);
        for _ in 0..4 {
            rig.step();
        }
        let lost: Vec<String> = rig
            .notes
            .borrow()
            .iter()
            .filter(|n| n.starts_with("Lost"))
            .cloned()
            .collect();
        assert_eq!(
            lost,
            [
                "Lost(Qmi { result: 1, error: 0 }, 1ms)",
                "Lost(Qmi { result: 1, error: 0 }, 2ms)",
                "Lost(Qmi { result: 1, error: 0 }, 4ms)",
                "Lost(Qmi { result: 1, error: 0 }, 4ms)",
            ]
        );
        rig.service.borrow_mut().reject = None;
        rig.step();
        assert_eq!(rig.notes.borrow().last().unwrap(), "Enabled(Rate(50))");
        rig.service.borrow_mut().incoming.push_back(crate::client::Packet::Gone);
        rig.step();
        assert_eq!(rig.notes.borrow().last().unwrap(), "Lost(ServiceGone, 1ms)");
    }

    #[test]
    fn stepping_ends_when_senders_are_gone() {
        let Rig { mut worker, tx, rx, .. } = Rig::new(true);
        drop(tx);
        assert!(!worker.step(&rx));
    }

    #[test]
    fn reports_from_before_disable_are_not_delivered_after_next_enable() {
        let mut rig = Rig::streaming(true, 20_000_000);
        rig.push(19_000_000, &testutil::sample(&[1.0, 1.0, 1.0], 3));
        rig.push(19_100_000, &testutil::sample(&[2.0, 2.0, 2.0], 3));
        rig.request(false, 20_000_000);
        rig.step();
        rig.out.borrow_mut().clear();
        rig.request(true, 20_000_000);
        rig.step();
        rig.step();
        assert!(rig.out.borrow().is_empty());
        assert_eq!(rig.notes.borrow().last().unwrap(), "Enabled(Rate(50))");
    }

    #[test]
    fn orientation_links_to_own_sensor_and_enables_on_change() {
        let rig = Rig::orienting();
        assert!(
            rig.notes
                .borrow()
                .contains(&"Connected(Suid { low: 3, high: 4 })".to_owned())
        );
        let requests = rig.service.borrow().requests.clone();
        let enables: Vec<(Suid, u32)> = requests
            .iter()
            .filter(|(_, m, _)| *m == id::ON_CHANGE_CONFIG)
            .map(|(suid, m, _)| (*suid, *m))
            .collect();
        assert_eq!(enables, [(ORIENT, id::ON_CHANGE_CONFIG)]);
        assert_eq!(rig.configs(), Vec::<Vec<u8>>::new());
        assert_eq!(rig.notes.borrow().last().unwrap(), "Enabled(OnChange)");
    }

    #[test]
    fn idle_orientation_waits_long_poll_and_a_stream_the_short_one() {
        let mut rig = Rig::orienting();
        rig.step();
        let wait = *rig.service.borrow().waits.last().unwrap();
        assert!(wait > FAST.poll && wait <= FAST.on_change_poll, "{wait:?}");
        let mut rig = Rig::streaming(true, 20_000_000);
        rig.step();
        assert!(*rig.service.borrow().waits.last().unwrap() <= FAST.poll);
    }

    #[test]
    fn new_period_does_not_reenable_orientation() {
        let mut rig = Rig::orienting();
        rig.request(true, 66_667_000);
        rig.step();
        assert_eq!(rig.service.borrow().requests_of(id::ON_CHANGE_CONFIG).len(), 1);
    }

    #[test]
    fn orientation_changes_reach_sink_with_boot_times() {
        let mut rig = Rig::orienting();
        rig.push_orientation(19_199_808, 1);
        rig.step();
        rig.push_orientation(19_200_000, 0);
        rig.step();
        assert_eq!(
            *rig.out.borrow(),
            [
                Out::Readings(vec![Reading::Orientation(Orientation {
                    timestamp_ns: 4_999_990_000,
                    rotation: 1
                })]),
                Out::Readings(vec![Reading::Orientation(Orientation {
                    timestamp_ns: 5_000_000_000,
                    rotation: 0
                })]),
            ]
        );
    }

    #[test]
    fn unknown_orientation_is_noted_and_dropped() {
        let mut rig = Rig::orienting();
        rig.push_orientation(1, -1);
        rig.step();
        assert!(rig.out.borrow().is_empty());
        assert_eq!(rig.notes.borrow().last().unwrap(), "NoRotation(-1)");
    }

    #[test]
    fn orientation_worker_ignores_samples_and_accel_worker_ignores_orientations() {
        let mut rig = Rig::orienting();
        let s = testutil::sample(&[1.0, 2.0, 3.0], 3);
        rig.service
            .borrow_mut()
            .incoming
            .push_back(report_at(ORIENT, &[(id::SENSOR_EVENT, 1, &s)]));
        rig.step();
        assert!(rig.out.borrow().is_empty());
        let mut rig = Rig::streaming(true, 20_000_000);
        rig.service.borrow_mut().incoming.push_back(report_at(
            ACCEL,
            &[(id::DEVICE_ORIENT_EVENT, 1, &testutil::orientation(1))],
        ));
        rig.step();
        assert!(rig.out.borrow().is_empty());
    }

    #[test]
    fn orientation_flush_names_its_handle() {
        let mut rig = Rig::orienting();
        rig.send(Command::Flush);
        rig.step();
        assert_eq!(*rig.out.borrow(), [Out::Flush(orient::HANDLE)]);
    }

    #[test]
    fn deactivating_orientation_disables_it() {
        let mut rig = Rig::orienting();
        rig.request(false, 200_000_000);
        rig.step();
        assert_eq!(rig.service.borrow().requests_of(id::DISABLE_REQ).len(), 1);
        assert_eq!(rig.notes.borrow().last().unwrap(), "Stopped");
    }

    #[test]
    fn _orientation_is_reenabled_after_service_comes_back() {
        let mut rig = Rig::orienting();
        rig.service.borrow_mut().incoming.push_back(crate::client::Packet::Gone);
        rig.step();
        rig.step();
        assert_eq!(rig.service.borrow().requests_of(id::ON_CHANGE_CONFIG).len(), 2);
        assert_eq!(rig.notes.borrow().last().unwrap(), "Enabled(OnChange)");
    }

    #[test]
    fn orientation_turned_off_and_on_in_one_step_is_asked_for_again() {
        let mut rig = Rig::orienting();
        rig.request(false, 200_000_000);
        rig.request(true, 200_000_000);
        rig.step();
        assert_eq!(
            rig.sent(),
            [
                id::SUID_REQ,
                id::ON_CHANGE_CONFIG,
                id::DISABLE_REQ,
                id::ON_CHANGE_CONFIG
            ]
        );
        rig.push_orientation(19_200_000, 1);
        rig.step();
        assert_eq!(rig.out.borrow().len(), 1);
    }

    #[test]
    fn new_sink_gets_orientation_asked_for_again() {
        let mut rig = Rig::orienting();
        let second = Rc::new(RefCell::new(Vec::new()));
        rig.send(Command::Sink(FakeSink(Rc::clone(&second))));
        rig.step();
        assert_eq!(
            rig.sent(),
            [
                id::SUID_REQ,
                id::ON_CHANGE_CONFIG,
                id::DISABLE_REQ,
                id::ON_CHANGE_CONFIG
            ]
        );
        rig.push_orientation(19_200_000, 1);
        rig.step();
        assert!(rig.out.borrow().is_empty());
        assert_eq!(second.borrow().len(), 1);
    }

    #[test]
    fn orientation_turned_off_and_on_before_enabling_is_enabled_once() {
        let mut rig = Rig::of(Kind::Orientation, true);
        rig.request(true, 200_000_000);
        rig.request(false, 200_000_000);
        rig.request(true, 200_000_000);
        rig.step();
        assert_eq!(rig.sent(), [id::SUID_REQ, id::ON_CHANGE_CONFIG]);
    }

    #[test]
    fn accelerometer_turned_off_and_on_in_one_step_keeps_streaming() {
        let mut rig = Rig::streaming(true, 20_000_000);
        rig.request(false, 20_000_000);
        rig.request(true, 20_000_000);
        rig.step();
        assert_eq!(rig.sent(), [id::SUID_REQ, id::SENSOR_CONFIG]);
    }

    #[test]
    fn refused_second_ask_drops_link_and_links_again() {
        let mut rig = Rig::orienting();
        rig.service.borrow_mut().reject = Some(id::DISABLE_REQ);
        rig.request(false, 200_000_000);
        rig.request(true, 200_000_000);
        rig.step();
        assert_eq!(
            rig.notes.borrow().last().unwrap(),
            "Lost(Qmi { result: 1, error: 0 }, 1ms)"
        );
        rig.service.borrow_mut().reject = None;
        rig.step();
        assert_eq!(rig.notes.borrow().last().unwrap(), "Enabled(OnChange)");
    }
}
