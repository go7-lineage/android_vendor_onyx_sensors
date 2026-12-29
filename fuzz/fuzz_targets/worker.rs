//! HAL's worker against a fake service with scripted replies
#![no_main]

mod packets;

use libfuzzer_sys::arbitrary::{self, Arbitrary};
use libfuzzer_sys::fuzz_target;
use packets::{Body, DataType, Event, SENSOR, Sender, Step};
use ssc::Error;
use ssc::backoff::Backoff;
use ssc::client::{Packet, Transport};
use ssc::clock::Now;
use ssc::worker::{Command, Env, Kind, Note, Reading, Request, Sink, Timing, Worker};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::time::Duration;

const TIMING: Timing = Timing {
    request: Duration::ZERO,
    poll: Duration::ZERO,
    on_change_poll: Duration::ZERO,
    backoff: Backoff::new(Duration::ZERO, Duration::ZERO),
};

#[derive(Arbitrary, Debug)]
struct Round {
    refuse: bool,
    clock: Option<(u64, i64, u64)>,
    replies: Vec<Vec<Step>>,
    arriving: Vec<Step>,
    orders: Vec<Order>,
}

#[derive(Arbitrary, Debug)]
enum Order {
    Request { active: bool, period_ns: i64 },
    Flush,
    Sink,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Link {
    #[default]
    Down,
    Idle,
    Streaming,
}

#[derive(Default)]
struct Service {
    link: Link,
    refuse: bool,
    clock: Option<Now>,
    replies: VecDeque<Vec<Step>>,
    incoming: VecDeque<Packet>,
    pending: u16,
    flushed: usize,
}

struct World(Rc<RefCell<Service>>, Kind);

impl Env for World {
    type Link = Self;

    fn connect(&mut self) -> ssc::Result<Self> {
        if self.0.borrow().refuse {
            return Err(Error::NotFound);
        }
        Ok(Self(Rc::clone(&self.0), self.1))
    }

    fn now(&mut self) -> ssc::Result<Now> {
        self.0.borrow().clock.ok_or_else(|| io::Error::other("clock").into())
    }

    fn note(&mut self, note: &Note<'_>) {
        let was = self.0.borrow().link;
        let linking = matches!(note, Note::Connected(_) | Note::ConnectFailed(..));
        assert_eq!(linking, was == Link::Down, "{note:?} while {was:?}");
        self.0.borrow_mut().link = match note {
            Note::Connected(_) | Note::Stopped => Link::Idle,
            Note::Enabled(_) => Link::Streaming,
            Note::ConnectFailed(..) | Note::Lost(..) => Link::Down,
            Note::BadEvent(_) | Note::SensorError(_) | Note::NoRotation(_) => was,
        };
    }
}

impl Transport for World {
    fn send(&mut self, request: &[u8]) -> ssc::Result<()> {
        let pending = packets::txn(request);
        let mut service = self.0.borrow_mut();
        let steps = service.replies.pop_front().unwrap_or_else(|| {
            let data_type = match self.1 {
                Kind::Accel => DataType::Accel,
                Kind::Orientation => DataType::Orientation,
            };
            let found = Event {
                timestamp: 0,
                body: Body::Suids(data_type, vec![(SENSOR.low, SENSOR.high)]),
            };
            vec![
                Step::Response { txn: None, result: 0 },
                Step::Report(Sender::Lookup, vec![found]),
            ]
        });
        service.pending = pending;
        service
            .incoming
            .extend(steps.into_iter().map(|step| step.packet(pending)));
        Ok(())
    }

    fn recv(&mut self, _: Duration) -> ssc::Result<Option<Packet>> {
        Ok(self.0.borrow_mut().incoming.pop_front())
    }
}

impl Sink for World {
    fn readings(&mut self, readings: &[Reading]) {
        assert_eq!(self.0.borrow().link, Link::Streaming);
        assert_ne!(readings.len(), 0);
        for reading in readings {
            assert!(
                match (self.1, reading) {
                    (Kind::Accel, Reading::Acceleration(_)) => true,
                    (Kind::Orientation, Reading::Orientation(orientation)) => orientation.rotation < 4,
                    _ => false,
                },
                "{reading:?} from {:?}",
                self.1
            );
        }
    }

    fn flush_complete(&mut self, handle: i32) {
        assert_eq!(handle, self.1.handle());
        let mut service = self.0.borrow_mut();
        service.flushed = service.flushed.saturating_add(1);
    }
}

fuzz_target!(|input: (bool, Vec<Round>)| {
    let (orientation, rounds) = input;
    let kind = if orientation { Kind::Orientation } else { Kind::Accel };
    let service = Rc::new(RefCell::new(Service::default()));
    let mut worker = Worker::new(World(Rc::clone(&service), kind), kind, TIMING);
    let (sender, commands) = channel();
    let (mut sink, mut flushes) = (false, 0_usize);
    for round in rounds {
        let idle = {
            let mut service = service.borrow_mut();
            service.refuse = round.refuse;
            service.clock = round.clock.map(|(tick, boottime_ns, freq)| Now {
                tick,
                boottime_ns,
                freq,
            });
            service.replies = round.replies.into();
            let pending = service.pending;
            service
                .incoming
                .extend(round.arriving.into_iter().map(|step| step.packet(pending)));
            service.link == Link::Idle
        };
        if idle && round.orders.is_empty() {
            continue;
        }
        for order in round.orders {
            let command = match order {
                Order::Request { active, period_ns } => Command::Request(Request { active, period_ns }),
                Order::Flush => {
                    flushes = flushes.saturating_add(usize::from(sink));
                    Command::Flush
                }
                Order::Sink => {
                    sink = true;
                    Command::Sink(World(Rc::clone(&service), kind))
                }
            };
            assert!(sender.send(command).is_ok());
        }
        assert!(worker.step(&commands));
        assert_eq!(service.borrow().flushed, flushes);
    }
});
