use crate::queue::{EventQueue, SharedQueue};
use android_hardware_sensors::aidl::android::hardware::sensors::{
    Event::Event,
    ISensors::{ISensors, OperationMode::OperationMode, RateLevel::RateLevel, SharedMemInfo::SharedMemInfo},
    ISensorsCallback::ISensorsCallback,
    SensorInfo::{SENSOR_FLAG_BITS_CONTINUOUS_MODE, SENSOR_FLAG_BITS_ON_CHANGE_MODE, SensorInfo},
    SensorType::SensorType,
};
use binder::{ExceptionCode, Interface, Status, Strong};
use fmq::{MQDescriptor, SynchronizedReadWrite};
use log::info;
use ssc::worker::{Command, Request};
use ssc::{accel, orient};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, PoisonError};

/// The `ISensors` service
pub struct Sensors {
    state: Mutex<State>,
}

struct Slot {
    request: Request,
    commands: Sender<Command<SharedQueue>>,
}

impl Slot {
    fn send(&self, command: Command<SharedQueue>) -> binder::Result<()> {
        self.commands
            .send(command)
            .map_err(|_| Status::new_exception(ExceptionCode::ILLEGAL_STATE, None))
    }

    fn update(&mut self, request: Request) -> binder::Result<()> {
        self.request = request;
        self.send(Command::Request(request))
    }
}

struct State {
    accel: Slot,
    orientation: Slot,
}

impl State {
    fn slot(&mut self, handle: i32) -> binder::Result<&mut Slot> {
        match handle {
            accel::HANDLE => Ok(&mut self.accel),
            orient::HANDLE => Ok(&mut self.orientation),
            _ => Err(illegal_argument()),
        }
    }
}

impl Sensors {
    pub fn new(accel: Sender<Command<SharedQueue>>, orientation: Sender<Command<SharedQueue>>) -> Self {
        Self {
            state: Mutex::new(State {
                accel: Slot {
                    request: idle(),
                    commands: accel,
                },
                orientation: Slot {
                    request: idle(),
                    commands: orientation,
                },
            }),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> binder::Result<T>) -> binder::Result<T> {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

fn idle() -> Request {
    Request {
        active: false,
        period_ns: i64::from(accel::MAX_DELAY_US).saturating_mul(1000),
    }
}

fn illegal_argument() -> Status {
    Status::new_exception(ExceptionCode::ILLEGAL_ARGUMENT, None)
}

fn unsupported<T>() -> binder::Result<T> {
    Err(Status::new_exception(ExceptionCode::UNSUPPORTED_OPERATION, None))
}

fn accelerometer() -> SensorInfo {
    SensorInfo {
        sensorHandle: accel::HANDLE,
        name: accel::NAME.into(),
        vendor: accel::VENDOR.into(),
        version: accel::VERSION,
        r#type: SensorType::ACCELEROMETER,
        typeAsString: String::new(),
        maxRange: accel::MAX_RANGE,
        resolution: accel::RESOLUTION,
        power: accel::POWER_MA,
        minDelayUs: accel::MIN_DELAY_US,
        fifoReservedEventCount: 0,
        fifoMaxEventCount: 0,
        requiredPermission: String::new(),
        maxDelayUs: accel::MAX_DELAY_US,
        flags: SENSOR_FLAG_BITS_CONTINUOUS_MODE,
    }
}

fn orientation() -> SensorInfo {
    SensorInfo {
        sensorHandle: orient::HANDLE,
        name: orient::NAME.into(),
        vendor: orient::VENDOR.into(),
        version: orient::VERSION,
        r#type: SensorType::DEVICE_ORIENTATION,
        typeAsString: String::new(),
        maxRange: orient::MAX_RANGE,
        resolution: orient::RESOLUTION,
        power: orient::POWER_MA,
        minDelayUs: 0,
        fifoReservedEventCount: 0,
        fifoMaxEventCount: 0,
        requiredPermission: String::new(),
        maxDelayUs: 0,
        flags: SENSOR_FLAG_BITS_ON_CHANGE_MODE,
    }
}

impl Interface for Sensors {}

impl ISensors for Sensors {
    fn activate(&self, handle: i32, enabled: bool) -> binder::Result<()> {
        self.with(|s| {
            let slot = s.slot(handle)?;
            slot.update(Request {
                active: enabled,
                ..slot.request
            })
        })
    }

    fn batch(&self, handle: i32, period_ns: i64, _max_report_latency_ns: i64) -> binder::Result<()> {
        self.with(|s| {
            let slot = s.slot(handle)?;
            slot.update(Request {
                period_ns,
                ..slot.request
            })
        })
    }

    fn configDirectReport(&self, _handle: i32, _channel: i32, _rate: RateLevel) -> binder::Result<i32> {
        unsupported()
    }

    fn flush(&self, handle: i32) -> binder::Result<()> {
        self.with(|s| {
            let slot = s.slot(handle)?;
            if slot.request.active {
                slot.send(Command::Flush)
            } else {
                Err(illegal_argument())
            }
        })
    }

    fn getSensorsList(&self) -> binder::Result<Vec<SensorInfo>> {
        Ok(vec![accelerometer(), orientation()])
    }

    fn initialize(
        &self,
        events: &MQDescriptor<Event, SynchronizedReadWrite>,
        _wake_lock: &MQDescriptor<i32, SynchronizedReadWrite>,
        _callback: &Strong<dyn ISensorsCallback>,
    ) -> binder::Result<()> {
        self.with(|s| {
            s.accel.update(idle())?;
            s.orientation.update(idle())?;
            let queue = SharedQueue::new(EventQueue::new(events).ok_or_else(illegal_argument)?);
            info!("initialize: event queue ready");
            s.accel.send(Command::Sink(queue.clone()))?;
            s.orientation.send(Command::Sink(queue))
        })
    }

    fn injectSensorData(&self, _event: &Event) -> binder::Result<()> {
        unsupported()
    }

    fn registerDirectChannel(&self, _mem: &SharedMemInfo) -> binder::Result<i32> {
        unsupported()
    }

    fn setOperationMode(&self, mode: OperationMode) -> binder::Result<()> {
        if mode == OperationMode::NORMAL {
            Ok(())
        } else {
            unsupported()
        }
    }

    fn unregisterDirectChannel(&self, _channel: i32) -> binder::Result<()> {
        unsupported()
    }
}
