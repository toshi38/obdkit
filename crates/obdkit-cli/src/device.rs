//! What the tool needs from an adapter, and the pause it keeps between requests.

use obdkit_diag::Transport;
use obdkit_stn::{Adapter, CanTarget, Identity, Message, Protocol, ReadRequest};
use std::path::Path;
use std::time::{Duration, Instant};

/// An adapter: a [`Transport`] for requests, plus the few settings and facts the tool uses.
///
/// Implemented for [`obdkit_stn::Adapter`]. Like the transport, it has no way to send
/// anything but a [`ReadRequest`].
pub trait Device: Transport {
    /// The adapter's hardware, firmware and serial number.
    fn identity(&mut self) -> obdkit_stn::error::Result<Identity>;
    /// The voltage at the OBD connector's battery pin, in volts.
    fn voltage(&mut self) -> obdkit_stn::error::Result<f32>;
    /// The adapter's description of the selected protocol.
    fn protocol_description(&mut self) -> obdkit_stn::error::Result<String>;
    /// Selects a protocol preset.
    fn set_protocol(&mut self, protocol: Protocol) -> obdkit_stn::error::Result<()>;
    /// Sets how long the adapter waits for answers, in milliseconds.
    fn set_response_timeout(&mut self, milliseconds: u16) -> obdkit_stn::error::Result<()>;
}

impl Device for Adapter {
    fn identity(&mut self) -> obdkit_stn::error::Result<Identity> {
        Adapter::identity(self)
    }

    fn voltage(&mut self) -> obdkit_stn::error::Result<f32> {
        Adapter::voltage(self)
    }

    fn protocol_description(&mut self) -> obdkit_stn::error::Result<String> {
        Adapter::protocol_description(self)
    }

    fn set_protocol(&mut self, protocol: Protocol) -> obdkit_stn::error::Result<()> {
        Adapter::set_protocol(self, protocol)
    }

    fn set_response_timeout(&mut self, milliseconds: u16) -> obdkit_stn::error::Result<()> {
        Adapter::set_response_timeout(self, milliseconds)
    }
}

/// A transport that leaves at least `interval` between the end of one request and the
/// start of the next, so a control unit is never asked in a tight loop.
pub struct Paced<'t, T: Transport + ?Sized> {
    transport: &'t mut T,
    interval: Duration,
    last: Option<Instant>,
    sleep: fn(Duration),
}

impl<'t, T: Transport + ?Sized> Paced<'t, T> {
    pub fn new(transport: &'t mut T, interval: Duration) -> Self {
        Self::with_sleep(transport, interval, std::thread::sleep)
    }

    /// Like [`Paced::new`], waiting with `sleep`.
    pub fn with_sleep(transport: &'t mut T, interval: Duration, sleep: fn(Duration)) -> Self {
        Paced {
            transport,
            interval,
            last: None,
            sleep,
        }
    }
}

impl<T: Transport + ?Sized> Transport for Paced<'_, T> {
    fn request(
        &mut self,
        target: &CanTarget,
        request: &ReadRequest,
    ) -> obdkit_stn::error::Result<Vec<Message>> {
        if let Some(last) = self.last {
            let wait = self.interval.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                (self.sleep)(wait);
            }
        }
        let result = self.transport.request(target, request);
        self.last = Some(Instant::now());
        result
    }
}

/// The protocols `--protocol` can name, each with the name it is chosen by.
pub const PROTOCOLS: [(&str, Protocol); 5] = [
    ("hs-can-500", Protocol::HsCan500Kbps),
    ("hs-can-250", Protocol::HsCan250Kbps),
    ("ms-can-125", Protocol::MsCan125Kbps),
    ("hs-can-500-29bit", Protocol::HsCan500Kbps29Bit),
    ("hs-can-250-29bit", Protocol::HsCan250Kbps29Bit),
];

/// The name `--protocol` takes for `protocol`.
pub fn protocol_name(protocol: Protocol) -> &'static str {
    PROTOCOLS
        .iter()
        .find(|(_, known)| *known == protocol)
        .map_or("unnamed", |(name, _)| name)
}

/// The bus bit rate of `protocol`, in bits per second.
pub fn bit_rate(protocol: Protocol) -> u32 {
    match protocol {
        Protocol::HsCan500Kbps | Protocol::HsCan500Kbps29Bit => 500_000,
        Protocol::HsCan250Kbps | Protocol::HsCan250Kbps29Bit => 250_000,
        Protocol::MsCan125Kbps => 125_000,
    }
}

/// `protocol` in words: the bus, the bit rate and the identifier length.
pub fn describe_protocol(protocol: Protocol) -> String {
    let bus = match protocol {
        Protocol::MsCan125Kbps => "medium speed CAN (pins 3 and 11)",
        _ => "high speed CAN (pins 6 and 14)",
    };
    format!(
        "{}: {bus}, {} kbps, {} identifiers",
        protocol_name(protocol),
        bit_rate(protocol) / 1000,
        protocol.id_bits()
    )
}

/// The only `cu.usbserial-*` device in `directory`, if there is exactly one.
///
/// The names it reports hold adapter serial numbers, so callers print them through
/// [`crate::privacy::Privacy::port`].
pub fn find_port(directory: &Path) -> Result<String, PortError> {
    let mut found: Vec<String> = std::fs::read_dir(directory)
        .map_err(|error| PortError::Unreadable(format!("{}: {error}", directory.display())))?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("cu.usbserial-"))
        .map(|name| directory.join(name).display().to_string())
        .collect();
    found.sort();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(PortError::None),
        _ => Err(PortError::Several(found)),
    }
}

/// Why no serial device was chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortError {
    /// The directory of devices could not be listed.
    Unreadable(String),
    /// There is no `cu.usbserial-*` device.
    None,
    /// There are several, with these paths.
    Several(Vec<String>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{engine, Fake};
    use std::sync::Mutex;

    static SLEEPS: Mutex<Vec<Duration>> = Mutex::new(Vec::new());

    fn record(duration: Duration) {
        SLEEPS.lock().unwrap().push(duration);
    }

    #[test]
    fn a_pause_is_kept_between_requests_and_not_before_the_first() {
        let interval = Duration::from_secs(3600);
        let mut fake = Fake::new()
            .on(engine(), &[0x22, 0xF1, 0x00], &[])
            .on(engine(), &[0x22, 0xF1, 0x01], &[])
            .on(engine(), &[0x22, 0xF1, 0x02], &[]);
        let mut paced = Paced::with_sleep(&mut fake, interval, record);
        for low in 0..3u8 {
            let request = ReadRequest::new(&[0x22, 0xF1, low]).unwrap();
            assert!(paced.request(&engine(), &request).unwrap().is_empty());
        }
        fake.finish();
        let sleeps = SLEEPS.lock().unwrap().clone();
        assert_eq!(sleeps.len(), 2, "{sleeps:?}");
        for sleep in sleeps {
            assert!(sleep <= interval && sleep > interval - Duration::from_secs(60));
        }
    }

    #[test]
    fn no_pause_without_an_interval_and_errors_pass_through() {
        fn never(_: Duration) {
            panic!("slept without an interval");
        }
        let mut fake = Fake::new()
            .fails(
                engine(),
                &[0x22, 0xF1, 0x00],
                obdkit_stn::Error::AdapterReset,
            )
            .on(
                engine(),
                &[0x22, 0xF1, 0x00],
                &[(0x7E8, &[0x62, 0xF1, 0x00, 0x01])],
            );
        let mut paced = Paced::with_sleep(&mut fake, Duration::ZERO, never);
        let request = ReadRequest::new(&[0x22, 0xF1, 0x00]).unwrap();
        assert!(matches!(
            paced.request(&engine(), &request),
            Err(obdkit_stn::Error::AdapterReset)
        ));
        assert_eq!(paced.request(&engine(), &request).unwrap().len(), 1);
        fake.finish();
    }

    #[test]
    fn every_protocol_has_a_name_a_bit_rate_and_a_description() {
        let all = [
            (Protocol::HsCan500Kbps, "hs-can-500", 500_000, "11-bit"),
            (Protocol::HsCan250Kbps, "hs-can-250", 250_000, "11-bit"),
            (Protocol::MsCan125Kbps, "ms-can-125", 125_000, "11-bit"),
            (
                Protocol::HsCan500Kbps29Bit,
                "hs-can-500-29bit",
                500_000,
                "29-bit",
            ),
            (
                Protocol::HsCan250Kbps29Bit,
                "hs-can-250-29bit",
                250_000,
                "29-bit",
            ),
        ];
        assert_eq!(all.len(), PROTOCOLS.len());
        for (protocol, name, rate, bits) in all {
            assert_eq!(protocol_name(protocol), name);
            assert_eq!(bit_rate(protocol), rate);
            let words = describe_protocol(protocol);
            assert!(words.starts_with(name) && words.contains(bits), "{words}");
            assert!(words.contains(&format!("{} kbps", rate / 1000)), "{words}");
        }
        assert!(describe_protocol(Protocol::MsCan125Kbps).contains("medium speed"));
    }

    #[test]
    fn finds_the_port_only_when_there_is_exactly_one() {
        let directory =
            std::env::temp_dir().join(format!("obdkit-cli-find-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        assert_eq!(find_port(&directory), Err(PortError::None));

        std::fs::write(directory.join("cu.Bluetooth-Incoming-Port"), b"").unwrap();
        std::fs::write(directory.join("tty.usbserial-A"), b"").unwrap();
        std::fs::write(directory.join("cu.usbserial-A"), b"").unwrap();
        assert_eq!(
            find_port(&directory).unwrap(),
            directory.join("cu.usbserial-A").display().to_string()
        );

        std::fs::write(directory.join("cu.usbserial-B"), b"").unwrap();
        let Err(PortError::Several(found)) = find_port(&directory) else {
            panic!("expected several devices");
        };
        assert_eq!(found.len(), 2);
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(matches!(
            find_port(&directory),
            Err(PortError::Unreadable(_))
        ));
    }
}
