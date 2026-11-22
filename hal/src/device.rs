use crate::every::{Every, WARN_EVERY};
use log::{info, warn};
use ssc::client::Qrtr;
use ssc::clock::Now;
use ssc::worker::{Config, Env, Kind, Note};
use std::time::Duration;

const LOOKUP: Duration = Duration::from_secs(2);

/// The device's [`Env`] for one sensor's worker
pub struct Device {
    sensor: &'static str,
    bad_events: u64,
    warn: Every,
}

impl Device {
    /// Nothing logged yet for the sensor `kind`
    pub const fn new(kind: Kind) -> Self {
        Self {
            sensor: match kind {
                Kind::Accel => "accelerometer",
                Kind::Orientation => "device orientation",
            },
            bad_events: 0,
            warn: Every::new(WARN_EVERY),
        }
    }
}

impl Env for Device {
    type Link = Qrtr;

    fn connect(&mut self) -> ssc::Result<Qrtr> {
        Qrtr::connect(LOOKUP)
    }

    fn now(&mut self) -> ssc::Result<Now> {
        Ok(Now::read()?)
    }

    fn note(&mut self, note: &Note<'_>) {
        let sensor = self.sensor;
        match note {
            Note::Connected(suid) => info!("sensor core linked, {sensor} {suid}"),
            Note::ConnectFailed(e, retry) => {
                info!("sensor core not ready for {sensor} ({e}), next try in {retry:?}");
            }
            Note::Lost(e, retry) => warn!("sensor core link of {sensor} lost ({e}), next try in {retry:?}"),
            Note::Enabled(Config::Rate(hz)) => info!("{sensor} streaming at {hz} Hz"),
            Note::Enabled(Config::OnChange) => info!("{sensor} on"),
            Note::Stopped => info!("{sensor} stopped"),
            Note::BadEvent(e) => {
                self.bad_events = self.bad_events.saturating_add(1);
                if self.warn.due() {
                    warn!("bad sensor core event of {sensor} ({e}), {} so far", self.bad_events);
                }
            }
            Note::SensorError(code) => warn!("sensor core error {code} from {sensor}"),
            Note::NoRotation(state) => info!("{sensor}: state {state}, no rotation"),
        }
    }
}
