//! Byte transport to the adapter.

use std::io;
use std::time::{Duration, Instant};

/// A byte pipe to an adapter.
pub(crate) trait Link {
    /// Writes every byte.
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()>;

    /// Reads what is available into `buf`, waiting at most `timeout` for the first byte.
    /// `Ok(0)` means nothing arrived in that time.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize>;

    /// The time now, by the clock that this link's read timeouts run on. The driver
    /// measures every wait with it. For a real port that is the system clock, which is
    /// what this returns unless a link says otherwise. A link that stands in for hardware
    /// in tests keeps a clock of its own, moved on by its reads.
    fn now(&self) -> Instant {
        Instant::now()
    }
}

#[cfg(feature = "serial")]
pub(crate) use serial::SerialLink;

#[cfg(feature = "serial")]
mod serial {
    use super::Link;
    use std::io::{self, Read, Write};
    use std::time::Duration;

    /// A serial port, 8 data bits, no parity, 1 stop bit, no flow control.
    pub(crate) struct SerialLink {
        port: Box<dyn serialport::SerialPort>,
    }

    impl SerialLink {
        /// Opens `path` at `baud` bits per second.
        pub(crate) fn open(path: &str, baud: u32) -> io::Result<Self> {
            let port = serialport::new(path, baud)
                .timeout(Duration::from_millis(20))
                .open()
                .map_err(io::Error::from)?;
            Ok(Self { port })
        }

        /// Wraps a port that is already open.
        #[cfg(test)]
        pub(crate) fn from_port(port: Box<dyn serialport::SerialPort>) -> Self {
            Self { port }
        }
    }

    impl Link for SerialLink {
        fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.port.write_all(bytes)
        }

        fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
            // A zero timeout would turn the read into a busy poll.
            self.port
                .set_timeout(timeout.max(Duration::from_millis(1)))
                .map_err(io::Error::from)?;
            match self.port.read(buf) {
                Ok(count) => Ok(count),
                Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(0),
                Err(error) => Err(error),
            }
        }
    }
}

#[cfg(all(test, feature = "serial", unix))]
mod tests {
    use super::*;
    use serialport::{SerialPort, TTYPort};
    use std::io::{Read, Write};
    use std::time::Instant;

    /// A serial link on one end of a pseudo-terminal pair, and the other end.
    fn pair() -> (SerialLink, TTYPort) {
        let (ours, mut theirs) = TTYPort::pair().expect("pseudo-terminal pair");
        theirs.set_timeout(Duration::from_millis(500)).unwrap();
        (SerialLink::from_port(Box::new(ours)), theirs)
    }

    #[test]
    fn bytes_go_both_ways() {
        let (mut link, mut other) = pair();
        link.write_all(b"ATI\r").unwrap();
        let mut got = [0u8; 4];
        other.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"ATI\r");

        other.write_all(b"OK\r\r>").unwrap();
        let mut reply = Vec::new();
        let mut buf = [0u8; 16];
        while reply.len() < 5 {
            let count = link.read(&mut buf, Duration::from_millis(500)).unwrap();
            assert!(count > 0, "the reply should arrive");
            reply.extend_from_slice(&buf[..count]);
        }
        assert_eq!(reply, b"OK\r\r>");
    }

    #[test]
    fn a_read_with_nothing_to_read_returns_zero_after_the_timeout() {
        let (mut link, _other) = pair();
        let mut buf = [0u8; 16];
        let started = Instant::now();
        assert_eq!(link.read(&mut buf, Duration::from_millis(60)).unwrap(), 0);
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_millis(40),
            "returned after {waited:?}"
        );
        assert!(waited < Duration::from_secs(2), "returned after {waited:?}");
        assert_eq!(link.read(&mut buf, Duration::ZERO).unwrap(), 0);
    }

    #[test]
    fn a_serial_link_tells_the_time_by_the_system_clock() {
        let (link, _other) = pair();
        let before = Instant::now();
        let told = link.now();
        let after = Instant::now();
        assert!(before <= told && told <= after);
    }
}
