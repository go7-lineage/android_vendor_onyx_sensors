//! Client for Qualcomm Snapdragon Sensor Core (SSC)

pub mod accel;
pub mod backoff;
pub mod client;
pub mod clock;
pub mod error;
pub mod msg;
pub mod orient;
pub mod qmi;
pub mod qrtr;
pub mod worker;

#[cfg(test)]
mod testutil;

pub use error::{Error, Result};
