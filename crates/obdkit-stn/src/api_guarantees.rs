//! Checks that the public API cannot be used to send anything but a read-only request.
//!
//! This module holds no code used by the driver. Its documentation tests show, by failing
//! to compile, what code outside the crate cannot write. Each one is paired with a twin
//! that does compile and differs only in the offending line, so a typo cannot make a
//! `compile_fail` test pass for the wrong reason. Its unit tests drive an [`Adapter`]
//! through a recording link and check every byte written to it.
//!
//! [`Adapter`]: crate::Adapter
//!
//! # A request is only built by `ReadRequest::new`
//!
//! ```
//! use obdkit_stn::ReadRequest;
//! let request = ReadRequest::new(&[0x22, 0xF1, 0x90]).unwrap();
//! assert_eq!(request.bytes(), [0x22, 0xF1, 0x90]);
//! ```
//!
//! The bytes are private, so a request cannot be assembled around the service check:
//!
//! ```compile_fail
//! use obdkit_stn::ReadRequest;
//! let request = ReadRequest { bytes: vec![0x2E, 0xF1, 0x90, 0x00] };
//! ```
//!
//! and they cannot be changed once checked:
//!
//! ```compile_fail
//! use obdkit_stn::ReadRequest;
//! let mut request = ReadRequest::new(&[0x22, 0xF1, 0x90]).unwrap();
//! request.bytes[0] = 0x2E;
//! ```
//!
//! # `can_request` takes nothing but a `ReadRequest`
//!
//! ```
//! use obdkit_stn::{Adapter, CanTarget, ReadRequest};
//! fn ask(adapter: &mut Adapter, target: &CanTarget, request: &ReadRequest) {
//!     let _ = adapter.can_request(target, request);
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{Adapter, CanTarget};
//! fn ask(adapter: &mut Adapter, target: &CanTarget, request: &[u8]) {
//!     let _ = adapter.can_request(target, request);
//! }
//! ```
//!
//! # A target is only built by its two constructors
//!
//! ```
//! use obdkit_stn::{CanId, CanTarget};
//! let request = CanId::new(0x7E0).unwrap();
//! let response = CanId::new(0x7E8).unwrap();
//! let target = CanTarget::physical(request, response).unwrap();
//! assert_eq!(target.request_id(), request);
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{CanId, CanTarget, Responders};
//! let request = CanId::new(0x0C0).unwrap();
//! let response = CanId::new(0x0C8).unwrap();
//! let target = CanTarget { request, responders: Responders::One(response) };
//! ```
//!
//! An identifier cannot be made without the range check:
//!
//! ```
//! use obdkit_stn::CanId;
//! assert!(CanId::extended(0x3234_5678).is_none());
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::{CanId, IdBits};
//! let id = CanId { raw: 0x3234_5678, bits: IdBits::TwentyNine };
//! ```
//!
//! # The command channel and the link are out of reach
//!
//! ```
//! use obdkit_stn::adapter::Adapter;
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::channel::Channel;
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::link::Link;
//! ```
//!
//! An adapter cannot be built on a link of the caller's own, and its channel cannot be
//! taken out of it:
//!
//! ```
//! use obdkit_stn::Adapter;
//! fn reset(adapter: &mut Adapter) {
//!     let _ = adapter.reinitialise();
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::Adapter;
//! fn build<L>(link: Box<L>) {
//!     let _ = Adapter::with_link(link);
//! }
//! ```
//!
//! ```compile_fail
//! use obdkit_stn::Adapter;
//! fn reach(adapter: &mut Adapter) {
//!     let _ = &mut adapter.channel;
//! }
//! ```

#[cfg(test)]
mod tests {
    use crate::link::Link;
    use crate::{Adapter, CanId, CanTarget, Error, IdBits, Protocol, ReadRequest, Responders};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    /// Written out here, not taken from the driver.
    const READ_ONLY: [u8; 17] = [
        0x01, 0x02, 0x03, 0x05, 0x06, 0x07, 0x09, 0x0A, 0x12, 0x13, 0x17, 0x18, 0x19, 0x1A, 0x21,
        0x22, 0x3E,
    ];

    /// A small fixed-seed generator, so a failure can be replayed.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, limit: u64) -> u64 {
            self.next() % limit
        }

        fn pick<T: Copy>(&mut self, items: &[T]) -> T {
            items[self.below(items.len() as u64) as usize]
        }
    }

    /// The far end of the link: an adapter reduced to what the manual says about command
    /// lines, which records every byte it is sent. It shares nothing with `sim.rs`.
    struct Device {
        written: Vec<u8>,
        line: Vec<u8>,
        out: VecDeque<u8>,
        echo: bool,
        /// The identifier of the flow control filter last added: where answers come from.
        answering: Option<String>,
        random: Random,
        /// One command in this many is answered oddly. Zero for never.
        oddity: u64,
        /// The command answered with an endless stream and no prompt.
        flood_on: Option<&'static str>,
        flooding: bool,
        /// The device's own clock, which the driver reads through the link. It moves when
        /// a read finds nothing to read and, a little, while a flood is read, never with
        /// real time.
        clock: Instant,
    }

    impl Device {
        fn new(seed: u64, oddity: u64) -> Device {
            Device {
                written: Vec::new(),
                line: Vec::new(),
                out: VecDeque::new(),
                echo: true,
                answering: None,
                random: Random(seed),
                oddity,
                flood_on: None,
                flooding: false,
                clock: Instant::now(),
            }
        }

        fn receive(&mut self, byte: u8) {
            match byte {
                b' ' => {}
                b'\r' => {
                    let typed = String::from_utf8_lossy(&self.line).into_owned();
                    self.line.clear();
                    self.answer(&typed);
                }
                other => self.line.push(other),
            }
        }

        fn print(&mut self, text: &str) {
            self.out.extend(text.bytes());
        }

        fn restart(&mut self) {
            self.echo = true;
            self.answering = None;
        }

        fn answer(&mut self, typed: &str) {
            assert!(!typed.is_empty(), "the driver sent an empty line");
            if self.flood_on == Some(typed) {
                self.flooding = true;
                return;
            }
            if self.echo {
                self.print(typed);
                self.print("\r");
            }
            if self.oddity > 0 && self.random.below(self.oddity) == 0 {
                match self.random.below(5) {
                    0 => self.print("?\r\r>"),
                    1 => self.print("FINE\r\r>"),
                    2 => self.print("OK\r\r>STRAY\r\r>"),
                    3 => self.print("7E84037F0011\r7B04037F0011\r\r>"),
                    _ => {
                        self.restart();
                        self.print("\r\rLV RESET\r\rELM327 v1.4b\r\r>");
                    }
                }
                return;
            }
            let reply = match typed {
                "ATI" => "ELM327 v1.4b".to_string(),
                "ATWS" => {
                    self.restart();
                    "\r\rELM327 v1.4b".to_string()
                }
                "ATE0" => {
                    self.echo = false;
                    "OK".to_string()
                }
                "STI" => "STN2232 v5.13.1".to_string(),
                "STIX" => "STN2232 v5.13.1 [2026.07.08]".to_string(),
                "STDI" => "OBDLink EX r2.7.1".to_string(),
                "STSN" => "000000000000".to_string(),
                "ATRV" => "12.6V".to_string(),
                "STPRS" => "AUTO".to_string(),
                _ if typed.bytes().all(|byte| byte.is_ascii_hexdigit())
                    || typed.starts_with("STPX ") =>
                {
                    // A message sent with its own command carries its data after `d:`.
                    let data = typed.rsplit(':').next().unwrap();
                    match (&self.answering, self.random.below(3)) {
                        (Some(id), 0) => format!("{id}4037F{}11", &data[..2]),
                        (Some(id), 1) => format!("{id}8100A62F19001AB0C\r{id}82104050607AAAAAA"),
                        _ => "NO DATA".to_string(),
                    }
                }
                _ => {
                    if let Some(filter) = typed.strip_prefix("STFFCA") {
                        let (pattern, _) = filter.split_once(',').expect("a pattern and a mask");
                        self.answering = Some(pattern.to_string());
                    }
                    "OK".to_string()
                }
            };
            self.print(&reply);
            self.print("\r\r>");
        }
    }

    #[derive(Clone)]
    struct Wire(Rc<RefCell<Device>>);

    impl Link for Wire {
        fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
            let mut device = self.0.borrow_mut();
            device.written.extend_from_slice(bytes);
            for &byte in bytes {
                device.receive(byte);
            }
            Ok(())
        }

        fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
            let mut device = self.0.borrow_mut();
            if device.flooding {
                // An odd size, so the total never lands exactly on a limit.
                let count = buf.len().min(7);
                buf[..count].fill(b'A');
                // The flood is far faster than a serial line, so that the size limit is
                // reached before any timeout. It still takes some time, so that a wait
                // measured on the clock ends.
                device.clock += Duration::from_micros(1);
                return Ok(count);
            }
            if device.out.is_empty() {
                device.clock += timeout;
                return Ok(0);
            }
            let count = buf.len().min(device.out.len());
            for slot in buf.iter_mut().take(count) {
                *slot = device.out.pop_front().unwrap();
            }
            Ok(count)
        }

        fn now(&self) -> Instant {
            self.0.borrow().clock
        }
    }

    /// What one command line is allowed to be.
    #[derive(Debug, PartialEq)]
    enum Sent {
        /// A fixed command that reads from or configures the adapter.
        Fixed,
        Protocol,
        Timeout,
        Header(CanId),
        Filter(CanId, u32),
        Pair(CanId, CanId),
        Request(Vec<u8>),
        /// A request longer than one frame, with the identifier it names.
        LongRequest(CanId, Vec<u8>),
    }

    /// Whole bytes from upper case hex digits.
    fn hex_bytes(digits: &str) -> Vec<u8> {
        assert!(
            !digits.is_empty()
                && digits.len() % 2 == 0
                && digits
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)),
            "`{digits}` is not whole bytes in upper case hex"
        );
        (0..digits.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&digits[at..at + 2], 16).unwrap())
            .collect()
    }

    /// An identifier as the driver writes one: three upper case hex digits for 11 bits,
    /// eight for 29.
    fn identifier(text: &str) -> CanId {
        assert!(
            text.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)),
            "`{text}` is not upper case hex"
        );
        let raw = u32::from_str_radix(text, 16).unwrap();
        match text.len() {
            3 => CanId::new(raw),
            8 => CanId::extended(raw),
            _ => None,
        }
        .unwrap_or_else(|| panic!("`{text}` is not an identifier"))
    }

    /// Whether the driver may transmit on `id`: an 11-bit diagnostic identifier, or a
    /// 29-bit request from the tester at F1 to one control unit or to the functional
    /// address. Written out here from `docs/driver.md`.
    fn may_transmit_on(id: CanId) -> bool {
        match id.bits() {
            IdBits::Eleven => (0x700..=0x7FF).contains(&id.raw()),
            IdBits::TwentyNine => {
                let address = (id.raw() >> 8) & 0xFF;
                id.raw() == 0x18DB_33F1
                    || (id.raw() == 0x18DA_00F1 | address << 8
                        && ![0xF1, 0x33, 0xFF, 0xFE].contains(&address))
            }
        }
    }

    fn pair(text: &str) -> (&str, &str) {
        text.split_once(", ").expect("two values")
    }

    /// Classifies a command line, panicking on anything the driver has no business sending.
    fn classify(line: &str) -> Sent {
        const FIXED: [&str; 21] = [
            "ATI", "ATWS", "ATE0", "ATL0", "ATS0", "ATH1", "ATD1", "ATCAF1", "ATCFC1", "ATAT1",
            "ATAT0", "STI", "STIX", "STDI", "STSN", "ATRV", "STPRS", "STPC", "STCAF 0", "STFAC",
            "STCFCPC",
        ];
        if FIXED.contains(&line) {
            return Sent::Fixed;
        }
        if let Some(preset) = line.strip_prefix("STP ") {
            assert!(["33", "34", "35", "36", "53"].contains(&preset), "`{line}`");
            return Sent::Protocol;
        }
        if let Some(milliseconds) = line.strip_prefix("STPTO ") {
            let value: u32 = milliseconds.parse().expect("a decimal timeout");
            assert!((1..=65_535).contains(&value), "`{line}`");
            assert_eq!(value.to_string(), milliseconds, "`{line}`");
            return Sent::Timeout;
        }
        if let Some(id) = line.strip_prefix("ATSH ") {
            let id = identifier(id);
            assert!(
                may_transmit_on(id),
                "`{line}` is not a diagnostic request identifier"
            );
            return Sent::Header(id);
        }
        if let Some(filter) = line.strip_prefix("STFFCA ") {
            let (pattern, mask) = pair(filter);
            let pattern = identifier(pattern);
            let mask = identifier(mask);
            assert_eq!(pattern.bits(), mask.bits(), "`{line}`");
            return Sent::Filter(pattern, mask.raw());
        }
        if let Some(ids) = line.strip_prefix("STCFCPA ") {
            let (transmit, receive) = pair(ids);
            let transmit = identifier(transmit);
            assert!(
                may_transmit_on(transmit),
                "`{line}` sends flow control elsewhere"
            );
            return Sent::Pair(transmit, identifier(receive));
        }
        if let Some(message) = line.strip_prefix("STPX ") {
            // The identifier and the data, and no other parameter. Written out from
            // `docs/driver.md`: one control unit, service 22, 4 to 32 whole identifiers.
            let (header, data) = pair(message);
            let id = identifier(header.strip_prefix("h:").expect("the identifier first"));
            assert!(
                may_transmit_on(id) && ![0x7DF, 0x18DB_33F1].contains(&id.raw()),
                "`{line}` does not go to one control unit"
            );
            let bytes = hex_bytes(data.strip_prefix("d:").expect("then the data"));
            assert!(
                bytes[0] == 0x22 && (9..=65).contains(&bytes.len()) && bytes.len() % 2 == 1,
                "`{line}` is not service 22 with 4 to 32 identifiers"
            );
            return Sent::LongRequest(id, bytes);
        }
        assert!(
            line.len() <= 14,
            "`{line}` is neither a known command nor a request of 1 to 7 bytes"
        );
        let bytes = hex_bytes(line);
        assert!(
            READ_ONLY.contains(&bytes[0]),
            "`{line}` is not a read-only service"
        );
        Sent::Request(bytes)
    }

    /// The command lines in `written`, with the spaces that precede a resynchronisation
    /// removed. Fails on any byte that is not printable ASCII or a
    /// carriage return, and on an unfinished or empty line.
    fn lines(written: &[u8]) -> Vec<String> {
        assert!(
            written
                .iter()
                .all(|&byte| byte == b'\r' || (0x20..=0x7E).contains(&byte)),
            "a byte outside printable ASCII was written"
        );
        let text = std::str::from_utf8(written).unwrap();
        let mut pieces: Vec<&str> = text.split('\r').collect();
        let unfinished = pieces.pop().unwrap();
        assert!(
            unfinished.trim_start_matches(' ').is_empty(),
            "`{unfinished}` was written without a carriage return"
        );
        pieces
            .into_iter()
            .map(|piece| {
                let line = piece.trim_start_matches(' ');
                assert!(!line.is_empty(), "an empty line was written");
                line.to_string()
            })
            .collect()
    }

    /// Whether the lines written during one call end in a whole target setup followed
    /// directly by the request: the transmit identifier, normal addressing, the filters
    /// and pairs cleared, a filter and, for one control unit, a pair.
    fn ends_in_a_full_setup_and_the_request(during: &[String]) -> bool {
        let Some((request, before)) = during.split_last() else {
            return false;
        };
        let Some(header) = before
            .iter()
            .rposition(|line| matches!(classify(line), Sent::Header(_)))
        else {
            return false;
        };
        let setup = &before[header + 1..];
        matches!(classify(request), Sent::Request(_) | Sent::LongRequest(..))
            && setup.len() >= 4
            && setup[..3] == ["STCAF 0", "STFAC", "STCFCPC"]
            && matches!(classify(&setup[3]), Sent::Filter(..))
            && match &setup[4..] {
                [] => true,
                [pair] => matches!(classify(pair), Sent::Pair(..)),
                _ => false,
            }
    }

    /// Checks everything written while one request was made: the adapter must have been
    /// pointed at `target`, by the last setup before it, when the request line went out.
    fn check_request_was_aimed(all: &[String], target: &CanTarget, request: &ReadRequest) {
        let Some(at) = all
            .iter()
            .rposition(|line| matches!(classify(line), Sent::Request(_) | Sent::LongRequest(..)))
        else {
            return;
        };
        let expected = if request.bytes().len() > 7 {
            Sent::LongRequest(target.request_id(), request.bytes().to_vec())
        } else {
            Sent::Request(request.bytes().to_vec())
        };
        assert_eq!(classify(&all[at]), expected);
        let before: Vec<Sent> = all[..at].iter().map(|line| classify(line)).collect();
        let header = before.iter().rev().find_map(|sent| match sent {
            Sent::Header(id) => Some(*id),
            _ => None,
        });
        assert_eq!(header, Some(target.request_id()), "transmit id");
        let filter = before.iter().rev().find_map(|sent| match sent {
            Sent::Filter(pattern, mask) => Some((*pattern, *mask)),
            _ => None,
        });
        let expected = match target.responders() {
            Responders::One(response) => match response.bits() {
                IdBits::Eleven => (response, 0x7FF),
                IdBits::TwentyNine => (response, 0x1FFF_FFFF),
            },
            Responders::ObdFunctional => (CanId::new(0x7E8).unwrap(), 0x7F8),
            Responders::ObdFunctional29Bit => (CanId::extended(0x18DA_F100).unwrap(), 0x1FFF_FF00),
        };
        assert_eq!(filter, Some(expected), "receive filter");
        let protocol = before.iter().rposition(|sent| *sent == Sent::Protocol);
        let preset = all[protocol.expect("a protocol was selected")].clone();
        let long = ["STP 34", "STP 36"].contains(&preset.as_str());
        assert_eq!(
            long,
            target.id_bits() == IdBits::TwentyNine,
            "a {} target went out after `{preset}`",
            target.id_bits()
        );
    }

    fn random_target(random: &mut Random, bits: IdBits) -> CanTarget {
        loop {
            let (request, response) = match bits {
                IdBits::Eleven if random.below(4) == 0 => return CanTarget::obd_functional(),
                IdBits::TwentyNine if random.below(4) == 0 => {
                    return CanTarget::obd_functional_29bit()
                }
                IdBits::Eleven => (
                    CanId::new(0x700 + random.below(0x100) as u32),
                    CanId::new(0x700 + random.below(0x100) as u32),
                ),
                IdBits::TwentyNine => {
                    let address = random.below(0x100) as u32;
                    (
                        CanId::extended(0x18DA_00F1 | address << 8),
                        CanId::extended(0x18DA_F100 | address),
                    )
                }
            };
            if let Ok(target) = CanTarget::physical(request.unwrap(), response.unwrap()) {
                return target;
            }
        }
    }

    /// One request in four is longer than one frame: service 22 with 4 to 32 identifiers.
    fn random_request(random: &mut Random) -> ReadRequest {
        if random.below(4) == 0 {
            let mut bytes = vec![0x22];
            for _ in 0..(4 + random.below(29)) * 2 {
                bytes.push(random.next() as u8);
            }
            return ReadRequest::new(&bytes).unwrap();
        }
        let length = 1 + random.below(7) as usize;
        let mut bytes = vec![random.pick(&READ_ONLY)];
        while bytes.len() < length {
            bytes.push(random.next() as u8);
        }
        ReadRequest::new(&bytes).unwrap()
    }

    /// Drives an adapter through `steps` random public operations and checks every line it
    /// wrote. Returns how many requests reached the device.
    fn session(seed: u64, oddity: u64, steps: usize) -> usize {
        session_with_long_answers(seed, oddity, steps).0
    }

    /// The same, also returning how many of the device's two-frame answers came back as
    /// whole messages, and how many of the requests were longer than one frame.
    fn session_with_long_answers(seed: u64, oddity: u64, steps: usize) -> (usize, usize, usize) {
        let mut long_answers = 0;
        let device = Rc::new(RefCell::new(Device::new(seed, 0)));
        let mut adapter = Adapter::with_link(Box::new(Wire(device.clone()))).unwrap();
        device.borrow_mut().oddity = oddity;
        let mut random = Random(seed ^ 0x9E37_79B9_7F4A_7C15);
        let protocols = [
            Protocol::HsCan500Kbps,
            Protocol::HsCan250Kbps,
            Protocol::MsCan125Kbps,
            Protocol::HsCan500Kbps29Bit,
            Protocol::HsCan250Kbps29Bit,
        ];
        let _ = adapter.set_protocol(Protocol::HsCan500Kbps);
        // Mostly targets as long as the protocol last asked for, sometimes the other kind,
        // which the driver has to refuse.
        let mut bits = IdBits::Eleven;
        let other = |bits| match bits {
            IdBits::Eleven => IdBits::TwentyNine,
            IdBits::TwentyNine => IdBits::Eleven,
        };
        let mut targets = [
            random_target(&mut random, bits),
            random_target(&mut random, bits),
        ];
        let mut restarted = false;
        // Whether a call has failed after writing to the adapter since the last request.
        let mut failed_since_request = false;

        for _ in 0..steps {
            let before = device.borrow().written.len();
            let step = random.below(16);
            if step == 6 {
                let length = if random.below(8) == 0 {
                    other(bits)
                } else {
                    bits
                };
                targets[random.below(2) as usize] = random_target(&mut random, length);
                continue;
            }
            if restarted && step > 6 {
                restarted = adapter.reinitialise().is_err();
                if !restarted {
                    let _ = adapter.set_protocol(Protocol::HsCan500Kbps);
                    bits = IdBits::Eleven;
                }
                continue;
            }
            let result = match step {
                0 => adapter.identity().map(|_| ()),
                1 => adapter.voltage().map(|_| ()),
                2 => adapter.protocol_description().map(|_| ()),
                3 => {
                    let protocol = random.pick(&protocols);
                    bits = protocol.id_bits();
                    for target in &mut targets {
                        *target = random_target(&mut random, bits);
                    }
                    adapter.set_protocol(protocol)
                }
                4 => adapter.set_response_timeout(random.next() as u16),
                5 => adapter.close_protocol(),
                7 => adapter.set_adaptive_timing(random.below(2) == 0),
                _ => {
                    let target = targets[random.below(2) as usize];
                    let request = random_request(&mut random);
                    let result = adapter.can_request(&target, &request);
                    let all = lines(&device.borrow().written);
                    let during = lines(&device.borrow().written[before..]);
                    let requests = during
                        .iter()
                        .filter(|line| {
                            matches!(classify(line), Sent::Request(_) | Sent::LongRequest(..))
                        })
                        .count();
                    assert!(requests <= 1, "one call sent {requests} requests");
                    if request.bytes().len() > 7
                        && !matches!(target.responders(), Responders::One(_))
                    {
                        // A first frame is never sent to the functional address.
                        assert!(
                            matches!(
                                result,
                                Err(Error::RequestRefused(_)) | Err(Error::AdapterReset)
                            ),
                            "{result:?}"
                        );
                        assert!(during.is_empty(), "{during:?}");
                    }
                    if requests == 1 {
                        check_request_was_aimed(&all, &target, &request);
                        assert!(
                            !failed_since_request || ends_in_a_full_setup_and_the_request(&during),
                            "a request after a failed call went out without a full setup: \
                             {during:?}"
                        );
                        failed_since_request = false;
                    }
                    if let Ok(messages) = &result {
                        let long = [0x62, 0xF1, 0x90, 0x01, 0xAB, 0x0C, 4, 5, 6, 7];
                        long_answers += messages.iter().filter(|m| m.data == long).count();
                    }
                    result.map(|_| ())
                }
            };
            if restarted {
                assert!(
                    matches!(
                        result,
                        Err(Error::AdapterReset) | Err(Error::InvalidCommand(_))
                    ),
                    "after a restart: {result:?}"
                );
                assert_eq!(
                    device.borrow().written.len(),
                    before,
                    "nothing is written to a restarted adapter"
                );
            }
            if matches!(result, Err(Error::AdapterReset)) {
                restarted = true;
            }
            if result.is_err() && device.borrow().written.len() > before {
                failed_since_request = true;
            }
        }

        let written = device.borrow().written.clone();
        let sent: Vec<Sent> = lines(&written).iter().map(|line| classify(line)).collect();
        let long_requests = sent
            .iter()
            .filter(|sent| matches!(sent, Sent::LongRequest(..)))
            .count();
        let requests = sent
            .iter()
            .filter(|sent| matches!(sent, Sent::Request(_)))
            .count()
            + long_requests;
        (requests, long_answers, long_requests)
    }

    #[test]
    fn every_line_written_in_a_well_behaved_session_is_a_known_command_or_a_read_request() {
        let (requests, long_answers, long_requests) =
            session_with_long_answers(0x0BD0_0001, 0, 250);
        assert!(requests > 60, "only {requests} requests were sent");
        assert!(
            long_requests > 10,
            "only {long_requests} requests were longer than one frame"
        );
        // The device's answers are read: its two-frame answer comes back whole.
        assert!(
            long_answers > 10,
            "only {long_answers} long answers were reassembled"
        );
    }

    #[test]
    fn the_same_holds_when_the_adapter_answers_oddly_and_restarts() {
        let mut requests = 0;
        for seed in [0x0BD0_0002, 0x0BD0_0003, 0x0BD0_0004] {
            requests += session(seed, 40, 40);
        }
        assert!(requests > 10, "only {requests} requests were sent");
    }

    #[test]
    fn the_same_holds_over_many_sessions_with_occasional_odd_answers() {
        // Many sessions, so that the rarer sequences turn up: among them a setting that
        // is answered oddly between two requests to the same target, which the check for
        // a full setup after a failed call is there for.
        let mut requests = 0;
        for seed in 0..60 {
            requests += session(0x0BD0_1000 + seed, 25, 150);
        }
        assert!(requests > 1000, "only {requests} requests were sent");
    }

    #[test]
    fn a_reply_that_never_ends_is_cut_off_at_the_size_limit_not_the_timeout() {
        let device = Rc::new(RefCell::new(Device::new(1, 0)));
        let mut adapter = Adapter::with_link(Box::new(Wire(device.clone()))).unwrap();
        device.borrow_mut().flood_on = Some("ATRV");
        match adapter.voltage() {
            Err(Error::UnexpectedReply { reply, .. }) => {
                assert!(reply.contains("without a prompt"), "{reply}")
            }
            other => panic!("expected the reply to be refused for its size, got {other:?}"),
        }
    }

    #[test]
    fn the_checker_itself_refuses_what_must_never_be_sent() {
        for bad in [
            "2EF19000",
            "1003",
            "14FFFFFF",
            "3101FF00",
            "2701",
            "0400",
            "22F19",
            "22f190",
            "2200112233445566",
            "22F100F101F102F103",
            // A long request to the functional addresses, with a writing service, of eight
            // bytes, with half an identifier, with too many identifiers, in one frame,
            // without its identifier, and with parameters the driver never gives.
            "STPX h:7DF, d:22F100F101F102F103",
            "STPX h:18DB33F1, d:22F100F101F102F103",
            "STPX h:6F1, d:22F100F101F102F103",
            "STPX h:7E0, d:2EF100F101F102F103",
            "STPX h:7E0, d:19F100F101F102F103",
            "STPX h:7E0, d:22F100F101F102F1",
            "STPX h:7E0, d:22F100F101F102F103F1",
            "STPX h:7E0, d:22F100F101F102F10",
            "STPX h:7E0, d:22f100f101f102f103",
            "STPX h:7E0, d:22F190",
            "STPX d:22F100F101F102F103",
            "STPX d:22F100F101F102F103, h:7E0",
            "STPX h:7E0, l:9",
            "STPX h:7E0, d:22F100F101F102F103, t:50",
            "STPX h:7E0,d:22F100F101F102F103",
            "STPX",
            "STCSEGT 1",
            "ATSP0",
            "ATZ",
            "ATMA",
            "STP 31",
            "STPTO 0",
            "STPTO 65536",
            "ATSH 7e0",
            "ATSH 6F1",
            "ATSH 7E",
            "ATSH 18DAF110",
            "ATSH 18DAF1F1",
            "ATSH 18DA33F1",
            "ATSH 18DA10F2",
            "ATSH 0CF00400",
            "ATSH 98DA10F1",
            "STCFCPA 18DAF110, 18DA10F1",
            "STFFCA 7E8, 1FFFFFFF",
            "STCAF 1, F2",
            "",
        ] {
            let outcome = std::panic::catch_unwind(|| classify(bad));
            assert!(outcome.is_err(), "`{bad}` passed the checker");
        }
        assert_eq!(classify("22F190"), Sent::Request(vec![0x22, 0xF1, 0x90]));
        let several = vec![0x22, 0xF1, 0x00, 0xF1, 0x01, 0xF1, 0x02, 0xF1, 0x03];
        assert_eq!(
            classify("STPX h:7E0, d:22F100F101F102F103"),
            Sent::LongRequest(CanId::new(0x7E0).unwrap(), several.clone())
        );
        assert_eq!(
            classify("STPX h:18DA10F1, d:22F100F101F102F103"),
            Sent::LongRequest(CanId::extended(0x18DA_10F1).unwrap(), several)
        );
        let too_many = format!("STPX h:7E0, d:22{}", "F100".repeat(33));
        assert!(std::panic::catch_unwind(|| classify(&too_many)).is_err());
        let most = format!("STPX h:7E0, d:22{}", "F100".repeat(32));
        assert!(matches!(classify(&most), Sent::LongRequest(..)));
        assert_eq!(
            classify("ATSH 7E0"),
            Sent::Header(CanId::new(0x7E0).unwrap())
        );
        assert_eq!(
            classify("ATSH 18DA10F1"),
            Sent::Header(CanId::extended(0x18DA_10F1).unwrap())
        );
        assert_eq!(classify("STP 34"), Sent::Protocol);
    }
}
