use crate::every::{Every, WARN_EVERY};
use android_hardware_sensors::aidl::android::hardware::sensors::{
    Event::{
        Event,
        EventPayload::{
            EventPayload,
            MetaData::{MetaData, MetaDataEventType::MetaDataEventType},
            Vec3::Vec3,
        },
    },
    ISensors::EVENT_QUEUE_FLAG_BITS_READ_AND_PROCESS,
    SensorStatus::SensorStatus,
    SensorType::SensorType,
};
use fmq::{MQDescriptor, MessageQueue, SynchronizedReadWrite};
use log::warn;
use ssc::worker::{Reading, Sink};
use ssc::{accel, orient};
use std::io;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// sensorservice event queue from `ISensors.initialize`
pub struct EventQueue {
    queue: MessageQueue<Event>,
    flushes: Vec<i32>,
    dropped: u64,
    warn: Every,
}

impl EventQueue {
    /// Attaches to sensorservice event queue.
    /// Is `None` if it lacks the event flag needed to wake sensorservice
    pub fn new(desc: &MQDescriptor<Event, SynchronizedReadWrite>) -> Option<Self> {
        let queue = MessageQueue::from_desc(desc, true);
        let _ = queue.event_flag_word()?;
        Some(Self {
            queue,
            flushes: Vec::new(),
            dropped: 0,
            warn: Every::new(WARN_EVERY),
        })
    }

    fn write(&mut self, readings: Vec<Event>) {
        let count = self.flushes.len().saturating_add(readings.len());
        let Some(mut txn) = self.queue.write_many(count) else {
            self.drop_readings(readings.len());
            return;
        };

        // This is not `txn.write` due to a bug in AIDL (in android-17.0.0_r1, fixed in _r2)
        // where the generated `WriteTo` puts union payloads at some arbitrary offset
        // TODO: remove workaround once LineageOS is based on _r2 or later
        let flushes = self.flushes.iter().copied().map(flush_complete);
        for (slot, event) in flushes.chain(readings).enumerate() {
            // SAFETY: reserved `count` slots and `slot` < `count`, so `txn.ptr(slot)` is aligned and writable.
            // `Event` is `repr(C)` so copied bytes do have the layout that sensorservice reads
            unsafe { ptr::write_volatile(txn.ptr(slot), event) };
        }

        // SAFETY: the loop above wrote all `count` slots
        unsafe { txn.assume_written(count) };
        drop(txn);
        self.flushes.clear();
        self.wake();
    }

    fn drop_readings(&mut self, count: usize) {
        self.dropped = self.dropped.saturating_add(u64::try_from(count).unwrap_or(u64::MAX));
        if self.warn.due() {
            warn!(
                "event queue full: {} readings dropped (so far), {} flushes waiting",
                self.dropped,
                self.flushes.len()
            );
        }
    }

    fn wake(&self) {
        if let Some(word) = self.queue.event_flag_word() {
            wake(word, EVENT_QUEUE_FLAG_BITS_READ_AND_PROCESS.cast_unsigned());
        }
    }
}

fn wake(word: &AtomicU32, bits: u32) {
    let old = word.fetch_or(bits, Ordering::SeqCst);
    if !old & bits == 0 {
        return;
    }

    // SAFETY: `word` is a live reference to the queue's flag word.
    // FUTEX_WAKE_BITSET ignores the two null arguments.
    let woken = unsafe {
        libc::syscall(
            libc::SYS_futex,
            word.as_ptr(),
            libc::FUTEX_WAKE_BITSET,
            i32::MAX,
            ptr::null::<libc::timespec>(),
            ptr::null::<u32>(),
            bits,
        )
    };
    if woken == -1 {
        warn!("waking event queue reader: {}", io::Error::last_os_error());
    }
}

fn event(reading: &Reading) -> Event {
    match reading {
        Reading::Acceleration(sample) => Event {
            timestamp: sample.timestamp_ns,
            sensorHandle: accel::HANDLE,
            sensorType: SensorType::ACCELEROMETER,
            payload: EventPayload::Vec3(Vec3 {
                x: sample.x,
                y: sample.y,
                z: sample.z,
                status: SensorStatus(sample.status),
            }),
        },
        Reading::Orientation(o) => Event {
            timestamp: o.timestamp_ns,
            sensorHandle: orient::HANDLE,
            sensorType: SensorType::DEVICE_ORIENTATION,
            payload: EventPayload::Scalar(f32::from(o.rotation)),
        },
    }
}

const fn flush_complete(handle: i32) -> Event {
    Event {
        timestamp: 0,
        sensorHandle: handle,
        sensorType: SensorType::META_DATA,
        payload: EventPayload::Meta(MetaData {
            what: MetaDataEventType::META_DATA_FLUSH_COMPLETE,
        }),
    }
}

impl Sink for EventQueue {
    fn readings(&mut self, readings: &[Reading]) {
        self.write(readings.iter().map(event).collect());
    }

    fn flush_complete(&mut self, handle: i32) {
        self.flushes.push(handle);
        self.write(Vec::new());
    }
}

#[derive(Clone)]
pub struct SharedQueue(Arc<Mutex<EventQueue>>);

impl SharedQueue {
    /// Shares `queue`
    pub fn new(queue: EventQueue) -> Self {
        Self(Arc::new(Mutex::new(queue)))
    }
}

impl Sink for SharedQueue {
    fn readings(&mut self, readings: &[Reading]) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).readings(readings);
    }

    fn flush_complete(&mut self, handle: i32) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .flush_complete(handle);
    }
}
