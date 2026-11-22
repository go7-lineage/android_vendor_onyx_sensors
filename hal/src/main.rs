//! Sensors HAL for Qualcomm Snapdragon Sensor Core

mod device;
mod every;
mod queue;
mod service;

use crate::queue::SharedQueue;
use android_hardware_sensors::aidl::android::hardware::sensors::ISensors::BnSensors;
use binder::{BinderFeatures, ProcessState};
use log::{LevelFilter, error, info};
use ssc::worker::{Command, Kind, Timing, Worker};
use std::process::ExitCode;
use std::sync::mpsc::{self, Sender};
use std::thread;

const SERVICE: &str = "android.hardware.sensors.ISensors/default";

fn start(kind: Kind) -> Option<Sender<Command<SharedQueue>>> {
    let (commands, received) = mpsc::channel();
    let name = match kind {
        Kind::Accel => "ssc-accel",
        Kind::Orientation => "ssc-orient",
    };

    let spawned = thread::Builder::new()
        .name(name.into())
        .spawn(move || Worker::new(device::Device::new(kind), kind, Timing::HAL).run(&received));
    match spawned {
        Ok(_) => Some(commands),
        Err(e) => {
            error!("starting the sensor core worker {name}: {e}");
            None
        }
    }
}

fn main() -> ExitCode {
    let _ = logger::init(
        logger::Config::default()
            .with_tag_on_device("sensors-ssc")
            .with_max_level(LevelFilter::Info),
    );
    let (Some(accel), Some(orientation)) = (start(Kind::Accel), start(Kind::Orientation)) else {
        return ExitCode::FAILURE;
    };

    ProcessState::set_thread_pool_max_thread_count(0);
    let sensors = BnSensors::new_binder(service::Sensors::new(accel, orientation), BinderFeatures::default());
    if let Err(e) = binder::add_service(SERVICE, sensors.as_binder()) {
        error!("registering {SERVICE}: {e:?}");
        return ExitCode::FAILURE;
    }

    info!("registered {SERVICE}");
    ProcessState::join_thread_pool();
    ExitCode::FAILURE
}
