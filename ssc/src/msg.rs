//! Sensor core messages

use crate::error::{Error, Result};
use crate::qmi::{self, Kind, Message};
use protobuf::{Message as _, MessageField};
use ssc_proto::sns;
use std::fmt;

/// QMI service number of the sensor core
pub const SERVICE: u32 = 400;
/// QMI message id of a control request and its response
pub const CONTROL: u16 = 0x20;
/// QMI message id of a small report indication
pub const REPORT_SMALL: u16 = 0x21;
/// QMI message id of a large report indication
pub const REPORT_LARGE: u16 = 0x22;

const REPORT_TYPE_LARGE: u8 = 1;
const PROCESSOR_APSS: i32 = 1;
const DELIVERY_NO_WAKEUP: i32 = 1;

/// Message ids inside `sns_client_request_msg` and `sns_client_event_msg`
pub mod id {
    /// `SNS_STD_MSGID_SNS_STD_ATTR_REQ`
    pub const ATTR_REQ: u32 = 1;
    /// `SNS_CLIENT_MSGID_SNS_CLIENT_DISABLE_REQ`
    pub const DISABLE_REQ: u32 = 10;
    /// `SNS_STD_MSGID_SNS_STD_ATTR_EVENT`
    pub const ATTR_EVENT: u32 = 128;
    /// `SNS_STD_MSGID_SNS_STD_ERROR_EVENT`
    pub const ERROR_EVENT: u32 = 130;
    /// `SNS_SUID_MSGID_SNS_SUID_REQ`
    pub const SUID_REQ: u32 = 512;
    /// `SNS_STD_SENSOR_MSGID_SNS_STD_SENSOR_CONFIG`
    pub const SENSOR_CONFIG: u32 = 513;
    /// `SNS_STD_SENSOR_MSGID_SNS_STD_ON_CHANGE_CONFIG`
    pub const ON_CHANGE_CONFIG: u32 = 514;
    /// `SNS_SUID_MSGID_SNS_SUID_EVENT`
    pub const SUID_EVENT: u32 = 768;
    /// `SNS_STD_SENSOR_MSGID_SNS_STD_SENSOR_PHYSICAL_CONFIG_EVENT`
    pub const PHYSICAL_CONFIG_EVENT: u32 = 768;
    /// `SNS_DEVICE_ORIENT_MSGID_SNS_DEVICE_ORIENT_EVENT`
    pub const DEVICE_ORIENT_EVENT: u32 = 776;
    /// `SNS_STD_SENSOR_MSGID_SNS_STD_SENSOR_EVENT`
    pub const SENSOR_EVENT: u32 = 1025;
}

/// Sensor unique id
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Suid {
    /// Low 64 bits
    pub low: u64,
    /// High 64 bits
    pub high: u64,
}

/// SUID sensor, which looks up the others
pub const SUID_LOOKUP: Suid = Suid {
    low: 0xabab_abab_abab_abab,
    high: 0xabab_abab_abab_abab,
};

impl From<Suid> for sns::Suid {
    fn from(suid: Suid) -> Self {
        Self {
            low: Some(suid.low),
            high: Some(suid.high),
            ..Self::default()
        }
    }
}

impl From<&sns::Suid> for Suid {
    fn from(suid: &sns::Suid) -> Self {
        Self {
            low: suid.low(),
            high: suid.high(),
        }
    }
}

fn encode(message: &impl protobuf::Message) -> Result<Vec<u8>> {
    message.write_to_bytes().map_err(|_| Error::Malformed("request"))
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

impl fmt::Display for Suid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}{:016x}", self.high, self.low)
    }
}

/// `sns_client_request_msg` for `msg_id` to `suid`
///
/// # Errors
/// - [`Error::Malformed`] the message can't be encoded
pub fn client_request(suid: Suid, msg_id: u32, payload: &[u8]) -> Result<Vec<u8>> {
    encode(&sns::ClientRequest {
        suid: MessageField::some(suid.into()),
        msg_id: Some(msg_id),
        suspend_config: MessageField::some(sns::client_request::SuspendConfig {
            processor: Some(PROCESSOR_APSS),
            delivery: Some(DELIVERY_NO_WAKEUP),
            ..Default::default()
        }),
        request: MessageField::some(sns::client_request::Request {
            payload: (!payload.is_empty()).then(|| payload.to_vec()),
            ..Default::default()
        }),
        ..Default::default()
    })
}

/// Encode lookup request (`sns_suid_req`)
///
/// # Errors
/// - [`Error::Malformed`] the message can't be encoded
pub fn suid_request(data_type: &str) -> Result<Vec<u8>> {
    encode(&sns::SuidRequest {
        data_type: Some(data_type.to_owned()),
        register_updates: Some(false),
        default_only: Some(true),
        ..Default::default()
    })
}

/// `sns_std_sensor_config` for streaming at `rate_hz`
///
/// # Errors
/// - [`Error::Malformed`] the message can't be encoded
pub fn sensor_config(rate_hz: f32) -> Result<Vec<u8>> {
    encode(&sns::SensorConfig {
        sample_rate: Some(rate_hz),
        ..Default::default()
    })
}

/// Builds QMI message that sends `sns_client_request_msg` to sensor core
///
/// # Errors
/// - [`Error::Malformed`] `request` is over 65533 bytes
pub fn control(txn: u16, request: &[u8]) -> Result<Vec<u8>> {
    let mut data = Vec::with_capacity(request.len().saturating_add(2));
    data.extend_from_slice(&qmi::len16(request.len())?.to_le_bytes());
    data.extend_from_slice(request);
    qmi::encode(
        Kind::Request,
        txn,
        CONTROL,
        &[(0x01, &data), (0x10, &[REPORT_TYPE_LARGE])],
    )
}

/// Client id in a control response
///
/// # Errors
/// - [`Error::Qmi`]: sensor core answered with a failure result
/// - [`Error::Malformed`] if the result is missing or short
pub fn control_response(msg: &Message<'_>) -> Result<u64> {
    msg.check_result()?;
    let value = msg.item(0x10)?.ok_or(Error::Malformed("SSC client id"))?;
    let (id, _) = value
        .split_first_chunk::<8>()
        .ok_or(Error::Malformed("SSC client id"))?;
    Ok(u64::from_le_bytes(*id))
}

/// Protobuf data (`sns_client_event_msg`) of a report indication
///
/// # Errors
/// - [`Error::Malformed`] if the data item is missing or short
pub fn report_data<'a>(msg: &Message<'a>) -> Result<&'a [u8]> {
    let value = msg.item(0x02)?.ok_or(Error::Malformed("SSC report"))?;
    let (&[l0, l1], rest) = value.split_first_chunk::<2>().ok_or(Error::Malformed("SSC report"))?;
    rest.get(..usize::from(u16::from_le_bytes([l0, l1])))
        .ok_or(Error::Malformed("SSC report length"))
}

/// Report event
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Message ID
    pub msg_id: u32,
    /// `QTimer` ticks
    pub timestamp: u64,
    /// Protobuf message for `msg_id`
    pub payload: Vec<u8>,
}

/// `sns_client_event_msg`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// Sensor
    pub suid: Suid,
    /// Sensor events, oldest first
    pub events: Vec<Event>,
}

/// Decode `sns_client_event_msg`
///
/// # Errors
/// - [`Error::Malformed`] for bad protobuf
pub fn decode_report(buf: &[u8]) -> Result<Report> {
    let report = sns::ClientEvent::parse_from_bytes(buf).map_err(|_| Error::Malformed("SSC report"))?;
    let suid = report
        .suid
        .as_ref()
        .ok_or(Error::Malformed("SSC report without SUID"))?;
    Ok(Report {
        suid: suid.into(),
        events: report
            .events
            .into_iter()
            .map(|e| Event {
                msg_id: e.msg_id(),
                timestamp: e.timestamp(),
                payload: e.payload.unwrap_or_default(),
            })
            .collect(),
    })
}

/// `sns_suid_event`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuidEvent {
    /// Data type
    pub data_type: String,
    /// Its sensors, default first, empty if none (yet?)
    pub suids: Vec<Suid>,
}

/// Decode a `sns_suid_event`
///
/// # Errors
/// - [`Error::Malformed`] for bad protobuf
pub fn decode_suid_event(buf: &[u8]) -> Result<SuidEvent> {
    let event = sns::SuidEvent::parse_from_bytes(buf).map_err(|_| Error::Malformed("SUID event"))?;
    Ok(SuidEvent {
        data_type: lossy(event.data_type()),
        suids: event.suid.iter().map(Suid::from).collect(),
    })
}

/// `sns_std_sensor_event`
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    /// Values; x, y, z in m/(s**2) for an accelerometer
    pub data: Vec<f32>,
    /// `sns_std_sensor_sample_status`:
    /// 0 - unreliable
    /// 1 - low
    /// 2 - medium
    /// 3 - high accuracy
    pub status: u64,
}

/// Decode a `sns_std_sensor_event`
///
/// # Errors
/// - [`Error::Malformed`] for bad protobuf
pub fn decode_sample(buf: &[u8]) -> Result<Sample> {
    let sample = sns::SensorEvent::parse_from_bytes(buf).map_err(|_| Error::Malformed("sample"))?;
    Ok(Sample {
        status: sample.status(),
        data: sample.data,
    })
}

/// Decode a `sns_device_orient_event` to its `sns_device_orient_event_type`
///
/// # Errors
/// - [`Error::Malformed`] for bad protobuf or a missing state
pub fn decode_device_orient(buf: &[u8]) -> Result<i64> {
    let event = sns::DeviceOrientEvent::parse_from_bytes(buf).map_err(|_| Error::Malformed("orientation"))?;
    event.state.ok_or(Error::Malformed("orientation without state"))
}

/// `sns_std_sensor_physical_config_event`
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PhysicalConfig {
    /// Hz
    pub sample_rate: Option<f32>,
    /// Minimum and maximum
    pub range: Vec<f32>,
    /// Resolution in data units
    pub resolution: Option<f32>,
    /// Hardware operating mode
    pub operation_mode: Option<String>,
    /// µA
    pub active_current: Option<u64>,
}

/// Decode a `sns_std_sensor_physical_config_event`
///
/// # Errors
/// [`Error::Malformed`] for bad protobuf
pub fn decode_physical_config(buf: &[u8]) -> Result<PhysicalConfig> {
    let config = sns::PhysicalConfigEvent::parse_from_bytes(buf).map_err(|_| Error::Malformed("config"))?;
    Ok(PhysicalConfig {
        sample_rate: config.sample_rate,
        range: config.range,
        resolution: config.resolution,
        operation_mode: config.operation_mode.as_deref().map(lossy),
        active_current: config.active_current,
    })
}

/// Decode `sns_std_error_event` to its `sns_std_error` code
///
/// # Errors
/// [`Error::Malformed`] for bad protobuf
pub fn decode_error(buf: &[u8]) -> Result<u64> {
    let event = sns::ErrorEvent::parse_from_bytes(buf).map_err(|_| Error::Malformed("error event"))?;
    Ok(event.error())
}

/// Attribute value
#[derive(Debug, Clone, PartialEq)]
pub enum AttrValue {
    /// Nested list
    List(Vec<Self>),
    /// String
    Str(String),
    /// Float
    Float(f32),
    /// Integer
    Int(i64),
    /// Boolean
    Bool(bool),
}

impl fmt::Display for AttrValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List(values) => {
                f.write_str("[")?;
                for (n, v) in values.iter().enumerate() {
                    if n > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{v}")?;
                }
                f.write_str("]")
            }
            Self::Str(s) => write!(f, "{s:?}"),
            Self::Float(v) => write!(f, "{v}"),
            Self::Int(v) => write!(f, "{v}"),
            Self::Bool(v) => write!(f, "{v}"),
        }
    }
}

/// One attribute (`sns_std_attr`)
#[derive(Debug, Clone, PartialEq)]
pub struct Attr {
    /// `sns_std_sensor_attr_id`
    pub id: i64,
    /// Its values
    pub values: Vec<AttrValue>,
}

/// Decode a `sns_std_attr_event`
///
/// # Errors
/// - [`Error::Malformed`] for bad protobuf or values nested too deep
pub fn decode_attributes(buf: &[u8]) -> Result<Vec<Attr>> {
    let event = sns::AttrEvent::parse_from_bytes(buf).map_err(|_| Error::Malformed("attributes"))?;
    Ok(event
        .attributes
        .iter()
        .map(|a| Attr {
            id: a.attr_id(),
            values: attr_values(&a.value),
        })
        .collect())
}

fn attr_values(value: &sns::AttrValue) -> Vec<AttrValue> {
    value.values.iter().filter_map(attr_value).collect()
}

fn attr_value(data: &sns::AttrValueData) -> Option<AttrValue> {
    if let Some(list) = data.subtype.as_ref() {
        Some(AttrValue::List(attr_values(list)))
    } else if let Some(s) = &data.str {
        Some(AttrValue::Str(lossy(s)))
    } else if let Some(v) = data.flt {
        Some(AttrValue::Float(v))
    } else if let Some(v) = data.sint {
        Some(AttrValue::Int(v))
    } else {
        data.boolean.map(AttrValue::Bool)
    }
}

/// Names of `sns_std_sensor_attr_id` 0..=28
pub const ATTR_NAMES: [&str; 29] = [
    "NAME",
    "VENDOR",
    "TYPE",
    "AVAILABLE",
    "VERSION",
    "API",
    "RATES",
    "RESOLUTIONS",
    "FIFO_SIZE",
    "ACTIVE_CURRENT",
    "SLEEP_CURRENT",
    "RANGES",
    "OP_MODES",
    "DRI",
    "STREAM_SYNC",
    "EVENT_SIZE",
    "STREAM_TYPE",
    "DYNAMIC",
    "HW_ID",
    "RIGID_BODY",
    "PLACEMENT",
    "PHYSICAL_SENSOR",
    "PHYSICAL_SENSOR_TESTS",
    "SELECTED_RESOLUTION",
    "SELECTED_RANGE",
    "ADDITIONAL_LOW_LATENCY_RATES",
    "PASSIVE_REQUEST",
    "DIRECT_CHANNEL_MAX_SAMPLE_RATE",
    "DIRECT_CHANNEL_MAX_REPORT_RATE",
];

impl Attr {
    /// Name of the attribute id, `"?"` if unknown
    #[must_use]
    pub fn name(&self) -> &'static str {
        usize::try_from(self.id)
            .ok()
            .and_then(|n| ATTR_NAMES.get(n))
            .copied()
            .unwrap_or("?")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        s.as_bytes()
            .chunks(2)
            .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
            .collect()
    }

    const SENSOR: Suid = Suid {
        low: 0x1122_3344_5566_7788,
        high: 0x99aa_bbcc_ddee_ff00,
    };

    #[test]
    fn suid_lookup_request_matches_protoc() {
        assert_eq!(suid_request("accel").unwrap(), hex("0a05616363656c10001801"));
        assert_eq!(
            client_request(SUID_LOOKUP, id::SUID_REQ, &suid_request("accel").unwrap()).unwrap(),
            hex("0a1209abababababababab11abababababababab15000200001a0408011001220d120b0a05616363656c10001801")
        );
    }

    #[test]
    fn sensor_config_request_matches_protoc() {
        assert_eq!(
            client_request(SENSOR, id::SENSOR_CONFIG, &sensor_config(10.0).unwrap()).unwrap(),
            hex("0a120988776655443322111100ffeeddccbbaa9915010200001a0408011001220712050d00002041")
        );
    }

    #[test]
    fn on_change_request_matches_protoc() {
        assert_eq!(
            client_request(SENSOR, id::ON_CHANGE_CONFIG, &[]).unwrap(),
            hex("0a120988776655443322111100ffeeddccbbaa9915020200001a04080110012200")
        );
    }

    #[test]
    fn disable_request_matches_protoc() {
        assert_eq!(
            client_request(SENSOR, id::DISABLE_REQ, &[]).unwrap(),
            hex("0a120988776655443322111100ffeeddccbbaa99150a0000001a04080110012200")
        );
    }

    #[test]
    fn control_request_wraps_the_protobuf() {
        let buf = control(3, &[0xaa, 0xbb]).unwrap();
        assert_eq!(
            buf,
            [0, 3, 0, 0x20, 0, 11, 0, 0x01, 4, 0, 2, 0, 0xaa, 0xbb, 0x10, 1, 0, 1]
        );
    }

    #[test]
    fn control_response_gives_client_id() {
        let buf = qmi::encode(
            Kind::Response,
            3,
            CONTROL,
            &[
                (0x02, &[0, 0, 0, 0]),
                (0x10, &7u64.to_le_bytes()),
                (0x11, &[0, 0, 0, 0]),
            ],
        )
        .unwrap();
        assert_eq!(control_response(&qmi::decode(&buf).unwrap()).unwrap(), 7);
    }

    #[test]
    fn report_data_strips_length_prefix() {
        let buf = qmi::encode(
            Kind::Indication,
            0,
            REPORT_LARGE,
            &[(0x01, &7u64.to_le_bytes()), (0x02, &[2, 0, 9, 8])],
        )
        .unwrap();
        assert_eq!(report_data(&qmi::decode(&buf).unwrap()).unwrap(), [9, 8]);
    }

    #[test]
    fn decode_report_from_protoc() {
        let report = decode_report(&hex(concat!(
            "0a120988776655443322111100ffeeddccbbaa9912310d0003000011e8030000000000001a210d0000504110011d00001dc2",
            "1d00001d42250ad7a33a2a064e4f524d414c30a00112210d010400001115cd5b07000000001a110d0000803e0d000000bf0d",
            "00001c411003"
        )))
        .unwrap();
        assert_eq!(report.suid, SENSOR);
        assert_eq!(report.events.len(), 2);
        let config = report.events.first().unwrap();
        assert_eq!((config.msg_id, config.timestamp), (id::PHYSICAL_CONFIG_EVENT, 1000));
        let config = decode_physical_config(&config.payload).unwrap();
        assert_eq!(config.sample_rate, Some(13.0));
        assert_eq!(config.range, [-39.25, 39.25]);
        assert_eq!(config.resolution, Some(0.00125));
        assert_eq!(config.operation_mode.as_deref(), Some("NORMAL"));
        assert_eq!(config.active_current, Some(160));
        let sample = report.events.get(1).unwrap();
        assert_eq!((sample.msg_id, sample.timestamp), (id::SENSOR_EVENT, 123_456_789));
        let sample = decode_sample(&sample.payload).unwrap();
        assert_eq!(sample.data, [0.25, -0.5, 9.75]);
        assert_eq!(sample.status, 3);
    }

    #[test]
    fn decode_suid_event_from_protoc() {
        let event = decode_suid_event(&hex(
            "0a05616363656c12120988776655443322111100ffeeddccbbaa991212090807060504030201111817161514131211",
        ))
        .unwrap();
        assert_eq!(event.data_type, "accel");
        assert_eq!(
            event.suids,
            [
                SENSOR,
                Suid {
                    low: 0x0102_0304_0506_0708,
                    high: 0x1112_1314_1516_1718
                }
            ]
        );
        assert_eq!(
            event.suids.first().unwrap().to_string(),
            "99aabbccddeeff001122334455667788"
        );
    }

    #[test]
    fn decode_attributes_from_protoc() {
        let attrs = decode_attributes(&hex(concat!(
            "0a0f0800120b0a0912076c736d366473740a19080612150a051d000050410a051d0000d0410a051d000050420a16080b1212",
            "0a100a0e0a051d00001dc20a051d00001d420a0f0810120b0a0921ffffffffffffffff0a08081112040a022801"
        )))
        .unwrap();
        let shown: Vec<String> = attrs
            .iter()
            .map(|a| format!("{} {}", a.name(), AttrValue::List(a.values.clone())))
            .collect();
        assert_eq!(
            shown,
            [
                "NAME [\"lsm6dst\"]",
                "RATES [13, 26, 52]",
                "RANGES [[-39.25, 39.25]]",
                "STREAM_TYPE [-1]",
                "DYNAMIC [true]"
            ]
        );
    }

    #[test]
    fn decode_orientation_events_from_protoc() {
        assert_eq!(decode_device_orient(&hex("0801")).unwrap(), 1);
        assert_eq!(decode_device_orient(&hex("0803")).unwrap(), 3);
        assert_eq!(decode_device_orient(&hex("08ffffffffffffffffff01")).unwrap(), -1);
    }

    #[test]
    fn orientation_event_without_state_is_malformed() {
        assert!(decode_device_orient(&[]).is_err());
    }

    #[test]
    fn error_event_gives_code() {
        assert_eq!(decode_error(&hex("0805")).unwrap(), 5);
    }
}
