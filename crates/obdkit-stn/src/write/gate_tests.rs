//! The gate against the simulated adapter and a simulated control unit with a fault
//! memory.
//!
//! The record store, the person and the host are stand-ins written here. What counts
//! as a state-changing frame on the simulated bus is written out here too, from the
//! read-only list of `docs/driver.md`, and shares nothing with the gate.

use super::*;
use crate::adapter::{Adapter, Protocol};
use crate::sim::{Ecu, Memory, OnClear, Sim, SimLink, Traffic, STREAM_BYTE_TIME};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// Seventeen characters standing in for a vehicle identification number.
pub(super) const NUMBER: &[u8; 17] = b"ZZZS1MULATEDZZZZZ";
const OTHER_NUMBER: &[u8; 17] = b"ZZZS1MULATEDZZZZY";
pub(super) const OPERATION: &str = "clear-stored-trouble-codes";
pub(super) const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
/// The code the simulated unit has stored, with a snapshot record, and one it lists
/// with nothing stored.
pub(super) const STORED: ([u8; 3], u8) = ([0x01, 0x23, 0x45], 0x2F);
const NOT_STORED: ([u8; 3], u8) = ([0x0A, 0xBC, 0xDE], 0x50);
/// The one frame a clear puts on the bus: a single frame of four bytes.
pub(super) const CLEAR_FRAME: [u8; 8] = [0x04, 0x14, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00];

fn with(head: &[u8], tail: &[u8]) -> Vec<u8> {
    [head, tail].concat()
}

fn memory() -> Memory {
    let mut memory = Memory::new(&[STORED, NOT_STORED]);
    memory
        .snapshots
        .push((STORED.0, vec![0x01, 0x02, 0xAA, 0xBB]));
    memory
}

/// The unit that is written to: it identifies itself, reports its session, the
/// speed and its voltage, and has a fault memory.
pub(super) fn engine() -> Ecu {
    Ecu::new(0x7E0, 0x7E8)
        .answer(&[0x22, 0xF1, 0x90], &with(&[0x62, 0xF1, 0x90], NUMBER))
        .answer(&[0x09, 0x02], &with(&[0x49, 0x02, 0x01], NUMBER))
        .answer(&[0x22, 0xF1, 0x87], &with(&[0x62, 0xF1, 0x87], b"SIM-PART"))
        .answer(&[0x22, 0xF1, 0x88], &with(&[0x62, 0xF1, 0x88], b"SIM-SW"))
        .answer(&[0x22, 0xF1, 0x89], &[0x7F, 0x22, 0x31])
        .answer(&[0x22, 0xF1, 0x91], &with(&[0x62, 0xF1, 0x91], b"HW-1"))
        .answer(
            &[0x22, 0xF1, 0x8C],
            &with(&[0x62, 0xF1, 0x8C], b"SERIAL-0001"),
        )
        .answer(&[0x22, 0xF1, 0x86], &[0x62, 0xF1, 0x86, 0x01])
        .answer(&[0x01, 0x0D], &[0x41, 0x0D, 0x00])
        // 12.6 V, in millivolts.
        .answer(&[0x01, 0x42], &[0x41, 0x42, 0x31, 0x38])
        .remembering(memory())
}

/// Another unit on the bus, which a request on the functional address reaches too.
pub(super) fn gearbox() -> Ecu {
    Ecu::new(0x7E1, 0x7E9).remembering(Memory::new(&[([0x07, 0x00, 0x01], 0x09)]))
}

/// Everything the record store was asked, in order, with how many state-changing
/// frames were on the bus at that moment.
#[derive(Debug, Clone, PartialEq)]
struct Event {
    kind: String,
    writes_on_the_bus: usize,
    /// The time on the simulator's clock.
    at: std::time::Instant,
}

/// What a test has the store do when a record of a kind is appended for the nth time.
type Hook = Box<dyn FnMut(&mut Sim)>;

/// A record store in memory.
struct Store {
    link: SimLink,
    events: Vec<Event>,
    records: Vec<Record>,
    approval: std::result::Result<(), String>,
    unresolved: Option<String>,
    dry_runs: HashMap<Digest, Previewed>,
    used: HashSet<Digest>,
    mirror: std::result::Result<(), String>,
    /// Appending a record of this kind fails.
    fail_on: Option<&'static str>,
    fail_intent: bool,
    fail_save: bool,
    /// Run when a record of this kind is appended for the nth time, counted from 0.
    hooks: Vec<(&'static str, usize, Hook)>,
    seen: HashMap<&'static str, usize>,
    /// How many random values were drawn. Each is the count, so that a failure can be
    /// replayed.
    nonces: u8,
    fail_nonce: bool,
}

impl Store {
    fn new(link: &SimLink) -> Store {
        Store {
            link: link.clone(),
            events: Vec::new(),
            records: Vec::new(),
            approval: Ok(()),
            unresolved: None,
            dry_runs: HashMap::new(),
            used: HashSet::new(),
            mirror: Ok(()),
            fail_on: None,
            fail_intent: false,
            fail_save: false,
            hooks: Vec::new(),
            seen: HashMap::new(),
            nonces: 0,
            fail_nonce: false,
        }
    }

    fn note(&mut self, kind: &str) {
        let writes_on_the_bus = writes_on_the_bus(&self.link).len();
        let at = self.link.0.borrow().now();
        self.events.push(Event {
            kind: kind.to_owned(),
            writes_on_the_bus,
            at,
        });
    }

    fn kinds(&self) -> Vec<&str> {
        self.events
            .iter()
            .map(|event| event.kind.as_str())
            .collect()
    }

    fn on(&mut self, kind: &'static str, nth: usize, hook: impl FnMut(&mut Sim) + 'static) {
        self.hooks.push((kind, nth, Box::new(hook)));
    }

    fn failed() -> io::Error {
        io::Error::new(io::ErrorKind::StorageFull, "the disk is full")
    }
}

impl Records for Store {
    fn vehicle(&mut self, _: &str) -> io::Result<()> {
        self.note("vehicle");
        Ok(())
    }

    fn approve(&mut self, _: &str, _: CanId, _: Option<&[u8]>) -> std::result::Result<(), String> {
        self.note("approve");
        self.approval.clone()
    }

    fn unresolved(&mut self, _: &str) -> std::result::Result<Option<String>, String> {
        self.note("unresolved");
        Ok(self.unresolved.clone())
    }

    fn append(&mut self, record: &Record) -> io::Result<()> {
        if self.fail_on == Some(record.kind) {
            return Err(Store::failed());
        }
        self.note(record.kind);
        self.records.push(record.clone());
        let seen = self.seen.entry(record.kind).or_insert(0);
        let nth = *seen;
        *seen += 1;
        for (kind, at, hook) in &mut self.hooks {
            if *kind == record.kind && *at == nth {
                hook(&mut self.link.0.borrow_mut());
            }
        }
        Ok(())
    }

    fn nonce(&mut self) -> io::Result<[u8; 16]> {
        if self.fail_nonce {
            return Err(Store::failed());
        }
        self.nonces += 1;
        Ok([self.nonces; 16])
    }

    fn save(&mut self, report: &Report) -> io::Result<()> {
        if self.fail_save {
            return Err(Store::failed());
        }
        self.note("save");
        self.dry_runs.insert(
            report.digest,
            Previewed {
                saved: report.saved.clone(),
                parts: report
                    .parts
                    .iter()
                    .map(|(name, digest)| (name.to_string(), *digest))
                    .collect(),
                nonce: report.nonce,
            },
        );
        Ok(())
    }

    fn previewed(&mut self, _: &str, digest: &Digest) -> std::result::Result<Previewed, String> {
        self.note("previewed");
        self.dry_runs
            .get(digest)
            .cloned()
            .ok_or_else(|| "no dry run record for this digest".to_owned())
    }

    fn used(&mut self, _: &str, digest: &Digest) -> std::result::Result<bool, String> {
        self.note("used");
        Ok(self.used.contains(digest))
    }

    fn mirror(&mut self, _: &str, _: &Digest) -> std::result::Result<(), String> {
        self.note("mirror");
        self.mirror.clone()
    }

    fn intent(&mut self, _: &str, digest: &Digest, intent: &Record) -> io::Result<()> {
        if self.fail_intent || !self.used.insert(*digest) {
            return Err(Store::failed());
        }
        self.append(intent)
    }
}

/// The person at the keyboard.
pub(super) struct Person {
    /// What is typed, or why nobody can be asked. `None` types what is asked for.
    pub(super) types: Option<std::result::Result<String, String>>,
    pub(super) asked: Vec<Confirmation>,
    /// Why the operating system did not authenticate the person, if it did not.
    pub(super) not_authenticated: Option<String>,
    pub(super) authenticated: usize,
    /// Run while the person types.
    pub(super) meanwhile: Option<Box<dyn FnMut()>>,
}

impl Operator for Person {
    fn authenticate(&mut self, _: &Confirmation) -> std::result::Result<(), String> {
        match &self.not_authenticated {
            Some(why) => Err(why.clone()),
            None => {
                self.authenticated += 1;
                Ok(())
            }
        }
    }

    fn typed(&mut self, confirmation: &Confirmation) -> std::result::Result<String, String> {
        self.asked.push(confirmation.clone());
        if let Some(meanwhile) = &mut self.meanwhile {
            meanwhile();
        }
        match &self.types {
            None => Ok(confirmation.expected()),
            Some(typed) => typed.clone(),
        }
    }
}

/// The computer.
pub(super) struct Computer {
    /// Shared, so that a test can change it while the person types.
    pub(super) power: Rc<RefCell<std::result::Result<Power, String>>>,
    pub(super) awake: std::result::Result<(), String>,
    pub(super) kept_awake: usize,
    pub(super) released: usize,
}

impl Host for Computer {
    fn power(&mut self) -> std::result::Result<Power, String> {
        self.power.borrow().clone()
    }

    fn stay_awake(&mut self) -> std::result::Result<(), String> {
        self.awake.clone()?;
        self.kept_awake += 1;
        Ok(())
    }

    fn may_sleep(&mut self) {
        self.released += 1;
    }
}

/// A vehicle, an adapter and everything around the gate.
struct Rig {
    link: SimLink,
    adapter: Adapter,
    store: Store,
    person: Person,
    host: Computer,
    tool: Tool,
    unit: UnitTarget,
}

fn rig_with(prepare: impl FnOnce(&mut Sim)) -> Rig {
    let mut sim = Sim::new();
    sim.bus = Some(vec![engine(), gearbox()]);
    prepare(&mut sim);
    let link = SimLink::new(sim);
    let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps).unwrap();
    let target = CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap());
    Rig {
        store: Store::new(&link),
        link,
        adapter,
        person: Person {
            types: None,
            asked: Vec::new(),
            not_authenticated: None,
            authenticated: 0,
            meanwhile: None,
        },
        host: Computer {
            power: Rc::new(RefCell::new(Ok(Power::Mains))),
            awake: Ok(()),
            kept_awake: 0,
            released: 0,
        },
        tool: Tool {
            version: "0.1.0".into(),
            commit: COMMIT.into(),
        },
        unit: UnitTarget::iso15765(target.unwrap()).unwrap(),
    }
}

fn rig() -> Rig {
    rig_with(|_| {})
}

pub(super) fn clear() -> &'static Operation {
    operation(OPERATION).unwrap()
}

impl Rig {
    /// A dry run, as a caller makes one. The digest it showed, if the plan can be
    /// executed.
    fn dry_run(&mut self) -> std::result::Result<Digest, Refusal> {
        let mut surroundings = Surroundings {
            tool: &self.tool,
            records: &mut self.store,
            operator: &mut self.person,
            host: &mut self.host,
        };
        match dry_run(&mut self.adapter, self.unit, clear(), &mut surroundings) {
            DryRun::Refused(refusal) => Err(refusal),
            DryRun::Planned { report, executable } => executable.map(|()| report.digest),
        }
    }

    /// An execute with the digest of a dry run, as a caller makes one.
    fn execute(&mut self, digest: &Digest) -> Outcome {
        let mut surroundings = Surroundings {
            tool: &self.tool,
            records: &mut self.store,
            operator: &mut self.person,
            host: &mut self.host,
        };
        execute(
            &mut self.adapter,
            self.unit,
            clear(),
            digest,
            &mut surroundings,
        )
    }

    /// A dry run and then an execute with its digest.
    fn run(&mut self) -> Outcome {
        let digest = self.dry_run().unwrap();
        self.execute(&digest)
    }

    fn sim<T>(&self, read: impl FnOnce(&mut Sim) -> T) -> T {
        read(&mut self.link.0.borrow_mut())
    }

    /// The fault memory of the unit at `index` on the bus.
    fn memory<T>(&self, index: usize, read: impl FnOnce(&mut Memory) -> T) -> T {
        self.sim(|sim| {
            let unit = &sim.bus.as_ref().unwrap()[index];
            read(&mut unit.memory.as_ref().unwrap().borrow_mut())
        })
    }

    /// How many times any unit on the bus cleared its memory, or was asked to.
    fn clears(&self) -> (usize, usize) {
        self.sim(|sim| {
            let (mut requests, mut cleared) = (0, 0);
            for unit in sim.bus.as_ref().unwrap() {
                if let Some(memory) = &unit.memory {
                    requests += memory.borrow().clear_requests;
                    cleared += memory.borrow().cleared;
                }
            }
            (requests, cleared)
        })
    }

    /// Nothing that changes a control unit reached the bus, and no unit cleared.
    fn assert_nothing_was_written(&self, case: &str) {
        assert_eq!(writes_on_the_bus(&self.link), [], "{case}");
        assert_eq!(self.clears(), (0, 0), "{case}");
    }
}

/// The services that only read, written out from `docs/driver.md`.
const READ_ONLY: [u8; 16] = [
    0x01, 0x02, 0x03, 0x05, 0x06, 0x07, 0x09, 0x0A, 0x12, 0x13, 0x17, 0x18, 0x19, 0x1A, 0x21, 0x22,
];

/// Every frame the adapter put on the bus that is not a read: anything but a single
/// frame that carries a read-only service, and a flow control frame.
pub(super) fn writes_on_the_bus(link: &SimLink) -> Vec<(u32, Vec<u8>)> {
    link.0
        .borrow()
        .transmitted
        .iter()
        .filter(|(_, data)| {
            let single_read = data[0] >> 4 == 0
                && (1..=7).contains(&(data[0] & 0x0F))
                && READ_ONLY.contains(&data[1]);
            let flow_control = data[0] >> 4 == 3;
            !single_read && !flow_control
        })
        .cloned()
        .collect()
}

fn refusal(outcome: &Outcome) -> &Refusal {
    match outcome {
        Outcome::Refused(refusal) => refusal,
        other => panic!("{other:?}"),
    }
}

// ---- the sequence when nothing goes wrong

#[test]
fn a_dry_run_reads_everything_sends_nothing_that_writes_and_keeps_its_record() {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    rig.assert_nothing_was_written("dry run");
    // The record of the dry run is in the store under its digest.
    let saved = &rig.store.dry_runs[&digest];
    assert!(saved.saved.starts_with(b"obdkit-saved-value 1\n"));
    assert_eq!(
        saved
            .parts
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        [
            "operation",
            "vehicle",
            "control unit",
            "requests",
            "saved value",
            "expected after",
            "tool",
            "dry run"
        ]
    );
    // The order: the listen before anything else, then the reads, the vehicle, the
    // approval, and the plan last.
    let kinds = rig.store.kinds();
    assert_eq!(kinds[0], "listen");
    let at = |kind: &str| kinds.iter().position(|known| *known == kind).unwrap();
    assert!(at("listen") < at("exchange"));
    assert!(at("vehicle") < at("identity") && at("identity") < at("approve"));
    assert!(at("approve") < at("unresolved") && at("unresolved") < at("voltage"));
    assert!(at("voltage") < at("plan") && at("plan") < at("save") && at("save") < at("saved"));
    assert_eq!(kinds.iter().filter(|kind| **kind == "voltage").count(), 5);
    // The value is read twice: the code list and the two records of the stored code.
    let reads = |request: &[u8]| {
        rig.store
            .records
            .iter()
            .filter(|record| record.field("request") == Some(&Field::Bytes(request.to_vec())))
            .count()
    };
    assert_eq!(reads(&[0x19, 0x02, 0xFF]), 2);
    assert_eq!(reads(&[0x19, 0x04, 0x01, 0x23, 0x45, 0xFF]), 2);
    assert_eq!(reads(&[0x19, 0x06, 0x01, 0x23, 0x45, 0xFF]), 2);
    // Nothing is read for the code that has nothing stored.
    assert_eq!(reads(&[0x19, 0x04, 0x0A, 0xBC, 0xDE, 0xFF]), 0);
    // A second dry run of the same vehicle, which has not changed, has a digest of its
    // own: it differs in the random value of the dry run and in nothing else.
    let second = rig.dry_run().unwrap();
    assert_ne!(second, digest);
    let (first, second) = (&rig.store.dry_runs[&digest], &rig.store.dry_runs[&second]);
    assert_eq!(first.saved, second.saved);
    assert_eq!(first.parts[..7], second.parts[..7]);
    assert_ne!(first.parts[7], second.parts[7]);
}

#[test]
fn the_report_of_a_dry_run_shows_what_the_design_asks_for() {
    let mut rig = rig();
    let mut unit = Connected::identify(&mut rig.adapter, rig.unit, &mut rig.store).unwrap();
    assert_eq!(unit.vehicle().vin().as_bytes(), NUMBER);
    assert_eq!(unit.vehicle().vin_tail(), "DZZZZZ");
    assert_eq!(unit.unit().part_number(), b"SIM-PART");
    assert_eq!(unit.unit().software_number(), Some(&b"SIM-SW"[..]));
    assert_eq!(unit.unit().software_version(), None);
    assert_eq!(unit.unit().hardware_number(), Some(&b"HW-1"[..]));
    assert_eq!(unit.unit().serial_number(), Some(&b"SERIAL-0001"[..]));
    assert_eq!(unit.unit().target(), rig.unit);
    let plan = unit
        .plan(
            clear(),
            Value::None,
            &rig.tool,
            &mut rig.host,
            &mut rig.store,
        )
        .unwrap();
    let report = plan.report();
    assert_eq!(report.operation, OPERATION);
    assert_eq!((report.version, report.stage), (1, 1));
    assert!(report.irreversible);
    assert_eq!(report.vin.as_bytes(), NUMBER);
    assert_eq!(
        report.vin_sources,
        [
            "data identifier F190 of the control unit",
            "OBD service 09, information type 02"
        ]
    );
    assert_eq!(report.request_id.to_string(), "7E0");
    assert_eq!(report.response_id.to_string(), "7E8");
    assert!(report.unit_evidence.is_some());
    // The exact bytes, to the one identifier.
    assert_eq!(report.requests.len(), 1);
    assert_eq!(report.requests[0].to.to_string(), "7E0");
    assert_eq!(report.requests[0].bytes, [0x14, 0xFF, 0xFF, 0xFF]);
    assert_eq!(
        report.codes,
        [
            StoredCode {
                code: STORED.0,
                status: STORED.1
            },
            StoredCode {
                code: NOT_STORED.0,
                status: NOT_STORED.1
            }
        ]
    );
    assert_eq!((report.stored, report.saved_records), (1, 2));
    assert_eq!(report.saved_sha256, Digest::of(&report.saved));
    assert_eq!(report.adapter_voltages, [12.6; 5]);
    assert_eq!(report.unit_voltages, [(0x7E8, 12.6)]);
    assert_eq!(report.speeds, [(0x7E8, 0)]);
    assert_eq!(report.host_power, Power::Mains);
    assert!(report.expected_after.contains("AF"));
    assert!(report
        .notes
        .iter()
        .any(|note| note.contains("enters no session")));
    assert!(report
        .notes
        .iter()
        .any(|note| note.contains("No restore exists")));
    assert_eq!(report.costs.len(), 5);
    assert_eq!(plan.digest(), report.digest);
    assert!(plan.executable().is_ok());
}

#[test]
fn an_execute_sends_the_clear_once_after_its_intent_and_reads_back() {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    let outcome = rig.execute(&digest);
    assert_eq!(outcome, Outcome::Verified);
    // One frame, the planned one, to the one unit.
    assert_eq!(
        writes_on_the_bus(&rig.link),
        [(0x7E0, CLEAR_FRAME.to_vec())]
    );
    assert_eq!(
        rig.memory(0, |memory| (memory.clear_requests, memory.cleared)),
        (1, 1)
    );
    assert_eq!(
        rig.memory(1, |memory| (memory.clear_requests, memory.cleared)),
        (0, 0)
    );
    // The intent was on record before the frame was on the bus, and everything else
    // of the sequence in its order.
    let intent = rig.store.events.iter().find(|event| event.kind == "intent");
    assert_eq!(intent.unwrap().writes_on_the_bus, 0);
    let kinds = rig.store.kinds();
    let last = |kind: &str| kinds.iter().rposition(|known| *known == kind).unwrap();
    assert!(last("previewed") < last("used") && last("used") < last("mirror"));
    assert!(last("mirror") < last("confirmed") && last("confirmed") < last("intent"));
    assert!(last("intent") < last("voltage") && last("voltage") < last("write"));
    assert!(last("write") < last("read-back") && last("read-back") < last("outcome"));
    assert_eq!(kinds.last(), Some(&"outcome"));
    let before_the_write = rig.store.events[last("write")].writes_on_the_bus;
    assert_eq!(before_the_write, 1);
    // The person was authenticated and then asked, once each, for this operation and
    // this vehicle.
    assert_eq!(rig.person.authenticated, 1);
    assert_eq!(rig.person.asked.len(), 1);
    assert_eq!(
        rig.person.asked[0].expected(),
        format!("{OPERATION} DZZZZZ")
    );
    assert_eq!(rig.person.asked[0].digest, digest);
    assert!(rig.person.asked[0].irreversible);
    // The host was kept awake for the sequence and released.
    assert_eq!((rig.host.kept_awake, rig.host.released), (1, 1));
    // The digest is used: a second execute with it is refused and sends nothing more.
    assert!(rig.store.used.contains(&digest));
    let again = rig.execute(&digest);
    // By then the unit holds no stored code, which is refused before the digest is
    // looked at.
    assert_eq!(refusal(&again).rule, Rule::NothingToDo);
    assert_eq!(writes_on_the_bus(&rig.link).len(), 1);
    // Adaptive timing is back on.
    assert_eq!(rig.sim(|sim| sim.adaptive_timing_mode()), 1);
}

#[test]
fn the_write_line_names_its_identifier_and_its_bytes_and_is_written_once() {
    let mut rig = rig();
    assert_eq!(rig.run(), Outcome::Verified);
    let log = rig.sim(|sim| sim.log.clone());
    let writes: Vec<&String> = log.iter().filter(|line| line.contains("d:14")).collect();
    // The shape of a read line, with no timeout of its own: the adapter waits the one
    // the gate set and the adapter confirmed straight before it.
    assert_eq!(writes, ["STPX h:7E0, d:14FFFFFF|ATSS"]);
    let write = log.iter().position(|line| line.contains("d:14")).unwrap();
    let set = log[..write]
        .iter()
        .rposition(|line| line.starts_with("STPTO"))
        .unwrap();
    assert_eq!(log[set], "STPTO 5100|ATSS");
    assert!(log.iter().all(|line| !line.contains("t:")), "{log:?}");
    // No line of the session is hex digits, and every line after the initialisation
    // has the ending.
    let first_shaped = log.iter().position(|line| line == "STBC 1").unwrap() + 1;
    for line in &log[first_shaped..] {
        assert!(line.ends_with("|ATSS"), "{line}");
        assert!(!line.bytes().all(|byte| byte.is_ascii_hexdigit()), "{line}");
    }
    // Every request line is a read, but that one.
    for line in log.iter().filter(|line| line.starts_with("STPX")) {
        let digits = line.split("d:").nth(1).unwrap();
        let service = u8::from_str_radix(&digits[..2], 16).unwrap();
        assert!(
            READ_ONLY.contains(&service) || *line == "STPX h:7E0, d:14FFFFFF|ATSS",
            "{line}"
        );
    }
    // The services the gate put on the bus, across the whole sequence.
    let mut services: Vec<u8> = rig.sim(|sim| {
        sim.transmitted
            .iter()
            .filter(|(_, data)| data[0] >> 4 == 0)
            .map(|(_, data)| data[1])
            .collect()
    });
    services.sort_unstable();
    services.dedup();
    assert_eq!(services, [0x01, 0x09, 0x14, 0x19, 0x22]);
}

#[test]
fn the_gate_works_on_a_bus_with_29_bit_identifiers() {
    let mut sim = Sim::new();
    let mut unit = engine();
    unit.extended = true;
    unit.request_id = 0x18DA_10F1;
    unit.response_id = 0x18DA_F110;
    sim.bus = Some(vec![unit]);
    let link = SimLink::new(sim);
    let mut adapter = Adapter::with_link(Box::new(link.clone())).unwrap();
    adapter.set_protocol(Protocol::HsCan500Kbps29Bit).unwrap();
    let target = CanTarget::physical(
        CanId::extended(0x18DA_10F1).unwrap(),
        CanId::extended(0x18DA_F110).unwrap(),
    )
    .unwrap();
    let mut rig = Rig {
        unit: UnitTarget::iso15765(target).unwrap(),
        store: Store::new(&link),
        link,
        adapter,
        ..rig()
    };
    assert_eq!(rig.run(), Outcome::Verified);
    assert_eq!(
        writes_on_the_bus(&rig.link),
        [(0x18DA_10F1, CLEAR_FRAME.to_vec())]
    );
    let log = rig.sim(|sim| sim.log.clone());
    assert!(log.contains(&"STPX h:18DA10F1, d:14FFFFFF|ATSS".to_owned()));
}

// ---- one requirement violated at a time

/// What a case does to a rig before the dry run, or between the dry run and the
/// execute.
type Spoil = fn(&mut Rig);

/// Runs a dry run on a rig prepared by `before`, and expects it refused by `rule`
/// with nothing written.
fn dry_run_refused(case: &str, before: Spoil, rule: Rule) {
    let mut rig = rig();
    before(&mut rig);
    match rig.dry_run() {
        Err(refusal) => assert_eq!(refusal.rule, rule, "{case}: {}", refusal.why),
        Ok(_) => panic!("{case}: not refused"),
    }
    rig.assert_nothing_was_written(case);
    // The refusal is on record, unless the record is what failed. That a plan cannot
    // be executed is said by the plan, which the caller reports.
    let said_by_the_plan = matches!(rule, Rule::UnitNotListed | Rule::Tool);
    assert!(
        rig.store.kinds().contains(&"refused") || rule == Rule::Audit || said_by_the_plan,
        "{case}"
    );
}

/// Makes a dry run on an untouched rig, then lets `between` change it, and expects
/// the execute refused by `rule` with nothing written.
fn execute_refused(case: &str, between: Spoil, rule: Rule) -> Rig {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    between(&mut rig);
    let outcome = rig.execute(&digest);
    let refusal = refusal(&outcome);
    assert_eq!(refusal.rule, rule, "{case}: {}", refusal.why);
    rig.assert_nothing_was_written(case);
    rig
}

fn override_answer(rig: &mut Rig, request: &[u8], answer: &[u8]) {
    rig.sim(|sim| {
        let unit = &mut sim.bus.as_mut().unwrap()[0];
        unit.answers.retain(|(known, _)| known != request);
        unit.answers.push((request.to_vec(), answer.to_vec()));
    });
}

fn remove_answer(rig: &mut Rig, request: &[u8]) {
    rig.sim(|sim| {
        let unit = &mut sim.bus.as_mut().unwrap()[0];
        unit.answers.retain(|(known, _)| known != request);
    });
}

fn voltages(rig: &mut Rig, readings: &[&str]) {
    rig.sim(|sim| sim.voltages = readings.iter().map(|reading| reading.to_string()).collect());
}

/// Every way a dry run is refused, each with the rule it rests on.
const DRY_RUN_CASES: &[(&str, Spoil, Rule)] = &[
    (
        "G4.9: a frame on the unit's request identifier",
        |rig| rig.sim(|sim| sim.traffic = vec![Traffic::standard(40, 0x7E0, &[0x02, 0x3E, 0x00])]),
        Rule::SecondTester,
    ),
    (
        "G4.9: a frame on the functional request identifier",
        |rig| rig.sim(|sim| sim.traffic = vec![Traffic::standard(900, 0x7DF, &[0x02, 0x01, 0x00])]),
        Rule::SecondTester,
    ),
    (
        "G4.9: the listen fails",
        |rig| rig.sim(|sim| sim.overrides.push(("STCMM0".into(), vec!["?".into()]))),
        Rule::ListenFailed,
    ),
    (
        "G4.9: no raw preset at the bit rate",
        |rig| rig.adapter.set_protocol(Protocol::HsCan250Kbps).unwrap(),
        Rule::ListenFailed,
    ),
    (
        "G4.1: no vehicle identification number anywhere",
        |rig| {
            override_answer(rig, &[0x22, 0xF1, 0x90], &[0x7F, 0x22, 0x31]);
            remove_answer(rig, &[0x09, 0x02]);
        },
        Rule::Vehicle,
    ),
    (
        "G4.1: two numbers that differ",
        |rig| override_answer(rig, &[0x09, 0x02], &with(&[0x49, 0x02, 0x01], OTHER_NUMBER)),
        Rule::Vehicle,
    ),
    (
        "G4.1: not a vehicle identification number",
        |rig| {
            override_answer(
                rig,
                &[0x22, 0xF1, 0x90],
                &with(&[0x62, 0xF1, 0x90], b"zzzs1mulatedzzzzz"),
            )
        },
        Rule::Vehicle,
    ),
    (
        "G4.2: no part number",
        |rig| override_answer(rig, &[0x22, 0xF1, 0x87], &[0x7F, 0x22, 0x31]),
        Rule::UnitIdentity,
    ),
    (
        "G4.2: neither software number nor version",
        |rig| override_answer(rig, &[0x22, 0xF1, 0x88], &[0x7F, 0x22, 0x31]),
        Rule::UnitIdentity,
    ),
    (
        "G4.2: an identifier that is not answered",
        |rig| remove_answer(rig, &[0x22, 0xF1, 0x91]),
        Rule::UnitIdentity,
    ),
    (
        "G4.3: a unit type that is not listed",
        |rig| {
            override_answer(
                rig,
                &[0x22, 0xF1, 0x87],
                &with(&[0x62, 0xF1, 0x87], b"SIM-PARU"),
            )
        },
        Rule::UnitNotListed,
    ),
    (
        "G4.3: a listed part number with another software number",
        |rig| {
            override_answer(
                rig,
                &[0x22, 0xF1, 0x88],
                &with(&[0x62, 0xF1, 0x88], b"SIM-SX"),
            )
        },
        Rule::UnitNotListed,
    ),
    (
        "G4.3: a software version the listed type does not report",
        |rig| override_answer(rig, &[0x22, 0xF1, 0x89], &with(&[0x62, 0xF1, 0x89], b"1.0")),
        Rule::UnitNotListed,
    ),
    (
        "G4.5: an extended session",
        |rig| override_answer(rig, &[0x22, 0xF1, 0x86], &[0x62, 0xF1, 0x86, 0x03]),
        Rule::Session,
    ),
    (
        "G4.5: a session that cannot be read",
        |rig| override_answer(rig, &[0x22, 0xF1, 0x86], &[0x7F, 0x22, 0x31]),
        Rule::Session,
    ),
    (
        "G4.8: the vehicle is not listed as writable",
        |rig| rig.store.approval = Err("the vehicle is not in the list".into()),
        Rule::NotApproved,
    ),
    (
        "section 8: an earlier write without an outcome",
        |rig| rig.store.unresolved = Some("a record".into()),
        Rule::Unresolved,
    ),
    (
        "G2.1: the code read is refused",
        |rig| {
            rig.sim(|sim| sim.bus.as_mut().unwrap()[0].memory = None);
            override_answer(rig, &[0x19, 0x02], &[0x7F, 0x19, 0x22]);
        },
        Rule::Value,
    ),
    (
        "G2.1: the code read is not answered",
        |rig| rig.sim(|sim| sim.bus.as_mut().unwrap()[0].memory = None),
        Rule::Value,
    ),
    (
        "G2.1: a list of the wrong length",
        |rig| {
            rig.sim(|sim| sim.bus.as_mut().unwrap()[0].memory = None);
            override_answer(rig, &[0x19, 0x02], &[0x59, 0x02, 0xFF, 0x01, 0x23, 0x45]);
        },
        Rule::Value,
    ),
    (
        "G2.1: two reads that differ",
        |rig| {
            // Seven reads identify the vehicle and the unit, one reads the session and
            // three make the first read of the value.
            rig.store.on("exchange", 10, |sim| {
                let unit = &sim.bus.as_ref().unwrap()[0];
                unit.memory.as_ref().unwrap().borrow_mut().codes[1].1 = 0x58;
            });
        },
        Rule::Value,
    ),
    (
        "nothing stored",
        |rig| rig.memory(0, |memory| memory.codes[0].1 = 0x50),
        Rule::NothingToDo,
    ),
    (
        "G3.1: a reading below the floor",
        |rig| voltages(rig, &["12.6V", "12.6V", "12.1V"]),
        Rule::AdapterVoltage,
    ),
    (
        "G3.1: a reading above the ceiling",
        |rig| voltages(rig, &["15.1V"]),
        Rule::AdapterVoltage,
    ),
    (
        "G3.1: readings too far apart",
        |rig| voltages(rig, &["12.4V", "12.8V"]),
        Rule::AdapterVoltage,
    ),
    (
        "G3.6: nothing on the battery pin",
        |rig| voltages(rig, &["0.0V"]),
        Rule::AdapterVoltage,
    ),
    (
        "G3.6: a reading that is not a voltage",
        |rig| voltages(rig, &["12.6V", "HELLO"]),
        Rule::AdapterVoltage,
    ),
    (
        "G3.2: a control unit below its floor",
        |rig| {
            // 11.9 V.
            override_answer(rig, &[0x01, 0x42], &[0x41, 0x42, 0x2E, 0x7C])
        },
        Rule::UnitVoltage,
    ),
    (
        "G3.2: a control unit above the ceiling",
        |rig| {
            // 15.1 V, with the adapter at 14.9 V.
            voltages(rig, &["14.9V"; 5]);
            override_answer(rig, &[0x01, 0x42], &[0x41, 0x42, 0x3A, 0xFC]);
        },
        Rule::UnitVoltage,
    ),
    (
        "G3.2: a control unit far from the adapter",
        |rig| {
            // 13.4 V against 12.6 V.
            override_answer(rig, &[0x01, 0x42], &[0x41, 0x42, 0x34, 0x58])
        },
        Rule::UnitVoltage,
    ),
    (
        "G4.10: the vehicle moves",
        |rig| override_answer(rig, &[0x01, 0x0D], &[0x41, 0x0D, 0x05]),
        Rule::Moving,
    ),
    (
        "G4.10: the speed cannot be read",
        |rig| remove_answer(rig, &[0x01, 0x0D]),
        Rule::Moving,
    ),
    (
        "G3.5: the host's battery is low",
        |rig| *rig.host.power.borrow_mut() = Ok(Power::Battery { percent: 49 }),
        Rule::HostPower,
    ),
    (
        "G3.5: the host's power cannot be read",
        |rig| *rig.host.power.borrow_mut() = Err("no power source is reported".into()),
        Rule::HostPower,
    ),
    (
        "the tool was not built from a commit",
        |rig| rig.tool.commit = format!("{COMMIT}-dirty"),
        Rule::Tool,
    ),
    (
        "G2.2: the record of the dry run cannot be kept",
        |rig| rig.store.fail_save = true,
        Rule::Audit,
    ),
    (
        "section 7: a record cannot be written",
        |rig| rig.store.fail_on = Some("exchange"),
        Rule::Audit,
    ),
];

#[test]
fn a_dry_run_is_refused_when_one_requirement_is_not_met_and_writes_nothing() {
    for (case, spoil, rule) in DRY_RUN_CASES {
        dry_run_refused(case, *spoil, *rule);
    }
    // The limits themselves are accepted.
    let mut rig = rig();
    voltages(&mut rig, &["12.2V", "12.5V", "12.2V", "12.5V", "12.3V"]);
    override_answer(&mut rig, &[0x01, 0x42], &[0x41, 0x42, 0x2E, 0xE0]);
    *rig.host.power.borrow_mut() = Ok(Power::Battery { percent: 50 });
    let digest = rig.dry_run().unwrap();
    assert_eq!(rig.store.dry_runs.len(), 1);
    assert!(rig.store.dry_runs.contains_key(&digest));
}

#[test]
fn a_unit_type_that_is_not_listed_gets_its_evidence_recorded_and_no_execute() {
    let mut rig = rig();
    override_answer(
        &mut rig,
        &[0x22, 0xF1, 0x87],
        &with(&[0x62, 0xF1, 0x87], b"OTHER"),
    );
    let mut unit = Connected::identify(&mut rig.adapter, rig.unit, &mut rig.store).unwrap();
    let plan = unit
        .plan(
            clear(),
            Value::None,
            &rig.tool,
            &mut rig.host,
            &mut rig.store,
        )
        .unwrap();
    // The dry run is complete and kept: it is the read-only evidence for the type.
    plan.save(&mut rig.store).unwrap();
    assert_eq!(plan.report().unit_evidence, None);
    assert!(plan
        .report()
        .notes
        .iter()
        .any(|note| note.contains("not on the operation's list")));
    assert_eq!(plan.executable().unwrap_err().rule, Rule::UnitNotListed);
    let digest = plan.digest();
    assert!(rig.store.dry_runs.contains_key(&digest));
    // And it cannot be confirmed, whatever the store and the person say.
    let refused = plan
        .confirm(&digest, &mut rig.store, &mut rig.person)
        .unwrap_err();
    assert_eq!(refused.rule, Rule::UnitNotListed);
    assert!(rig.person.asked.is_empty());
    rig.assert_nothing_was_written("unit type not listed");
}

/// Every way an execute is refused after a good dry run, each with its rule.
const EXECUTE_CASES: &[(&str, Spoil, Rule)] = &[
    (
        "G5.2: no dry run record for the digest",
        |rig| rig.store.dry_runs.clear(),
        Rule::NoDryRun,
    ),
    (
        "G5.5: the digest was used",
        |rig| {
            let digest = *rig.store.dry_runs.keys().next().unwrap();
            rig.store.used.insert(digest);
        },
        Rule::DigestUsed,
    ),
    (
        "G5.3: another code is stored by now",
        |rig| rig.memory(0, |memory| memory.codes[1].1 = 0x08),
        Rule::DigestDiffers,
    ),
    (
        "G5.3: the tool was rebuilt",
        |rig| rig.tool.commit = "f".repeat(40),
        Rule::DigestDiffers,
    ),
    (
        "G5.3: another vehicle",
        |rig| {
            override_answer(
                rig,
                &[0x22, 0xF1, 0x90],
                &with(&[0x62, 0xF1, 0x90], OTHER_NUMBER),
            );
            override_answer(rig, &[0x09, 0x02], &with(&[0x49, 0x02, 0x01], OTHER_NUMBER));
        },
        Rule::DigestDiffers,
    ),
    (
        "G5.3: another hardware number",
        |rig| {
            override_answer(
                rig,
                &[0x22, 0xF1, 0x91],
                &with(&[0x62, 0xF1, 0x91], b"HW-2"),
            )
        },
        Rule::DigestDiffers,
    ),
    (
        "section 7: the mirror",
        |rig| rig.store.mirror = Err("no mirror is configured".into()),
        Rule::Mirror,
    ),
    (
        "G5.6: something else is typed",
        |rig| rig.person.types = Some(Ok(format!("{OPERATION} dzzzzz"))),
        Rule::Confirmation,
    ),
    (
        "G5.6: only the operation is typed",
        |rig| rig.person.types = Some(Ok(OPERATION.into())),
        Rule::Confirmation,
    ),
    (
        "G5.6: yes is typed",
        |rig| rig.person.types = Some(Ok("yes".into())),
        Rule::Confirmation,
    ),
    (
        "G5.6: the operating system does not authenticate the person",
        |rig| rig.person.not_authenticated = Some("no password was given".into()),
        Rule::Confirmation,
    ),
    (
        "G5.6: nobody can be asked",
        |rig| rig.person.types = Some(Err("standard input is not a terminal".into())),
        Rule::Confirmation,
    ),
    (
        "G4.9: a second tester by the time of the execute",
        |rig| rig.sim(|sim| sim.traffic = vec![Traffic::standard(40, 0x7E0, &[0x02, 0x10, 0x03])]),
        Rule::SecondTester,
    ),
    (
        "G4.8: the approval was taken back",
        |rig| rig.store.approval = Err("not listed".into()),
        Rule::NotApproved,
    ),
    (
        "G3.5: the host cannot be kept awake",
        |rig| rig.host.awake = Err("no way to hold the host awake".into()),
        Rule::HostPower,
    ),
    (
        "G3.5: the host's battery is low by the time of the execute",
        |rig| *rig.host.power.borrow_mut() = Ok(Power::Battery { percent: 20 }),
        Rule::HostPower,
    ),
    (
        "G9.2: the intent cannot be made durable",
        |rig| rig.store.fail_intent = true,
        Rule::Audit,
    ),
    (
        "G2.2: the confirmation cannot be recorded",
        |rig| rig.store.fail_on = Some("confirmed"),
        Rule::Audit,
    ),
];

#[test]
fn an_execute_is_refused_when_one_requirement_is_not_met_and_writes_nothing() {
    for (case, spoil, rule) in EXECUTE_CASES {
        execute_refused(case, *spoil, *rule);
    }
}

#[test]
fn a_refused_digest_names_the_parts_that_differ() {
    let differing = |between: Spoil| {
        let mut rig = rig();
        let digest = rig.dry_run().unwrap();
        between(&mut rig);
        let outcome = rig.execute(&digest);
        refusal(&outcome).why.clone()
    };
    let why = differing(|rig| rig.memory(0, |memory| memory.codes[1].1 = 0x08));
    assert!(why.ends_with("It differs in: saved value"), "{why}");
    let why = differing(|rig| rig.tool.version = "0.2.0".into());
    assert!(why.ends_with("It differs in: tool"), "{why}");
    let why = differing(|rig| {
        override_answer(
            rig,
            &[0x22, 0xF1, 0x91],
            &with(&[0x62, 0xF1, 0x91], b"HW-2"),
        );
        rig.tool.version = "0.2.0".into();
    });
    assert!(why.ends_with("It differs in: control unit, tool"), "{why}");
    // A digest of another dry run of the same vehicle is not this plan's either.
    let mut rig = rig();
    let first = rig.dry_run().unwrap();
    rig.memory(0, |memory| memory.codes[1].1 = 0x08);
    let second = rig.dry_run().unwrap();
    assert_ne!(first, second);
    let outcome = rig.execute(&first);
    assert_eq!(refusal(&outcome).rule, Rule::DigestDiffers);
    rig.assert_nothing_was_written("the digest of an older dry run");
}

#[test]
fn the_checks_straight_before_the_write_refuse_what_changed_while_the_person_typed() {
    // Each of these is found after the confirmation and before the intent, so the
    // digest stays unused.
    type Meanwhile = fn(&mut Sim);
    let cases: [(&str, Meanwhile, Rule); 4] = [
        (
            "G2.4: the value changed",
            |sim| {
                let unit = &sim.bus.as_ref().unwrap()[0];
                unit.memory.as_ref().unwrap().borrow_mut().codes[1].1 = 0x58;
            },
            Rule::ValueChanged,
        ),
        (
            "G4.5: the unit left its default session",
            |sim| {
                let unit = &mut sim.bus.as_mut().unwrap()[0];
                unit.answers
                    .retain(|(request, _)| request != &[0x22, 0xF1, 0x86]);
                unit.answers
                    .push((vec![0x22, 0xF1, 0x86], vec![0x62, 0xF1, 0x86, 0x03]));
            },
            Rule::Session,
        ),
        (
            "G4.10: the vehicle started to move",
            |sim| {
                let unit = &mut sim.bus.as_mut().unwrap()[0];
                unit.answers.retain(|(request, _)| request != &[0x01, 0x0D]);
                unit.answers
                    .push((vec![0x01, 0x0D], vec![0x41, 0x0D, 0x09]));
            },
            Rule::Moving,
        ),
        (
            "G9.6: adaptive timing cannot be turned off",
            |sim| {
                sim.overrides.push(("ATAT0".into(), vec!["?".into()]));
            },
            Rule::Adapter,
        ),
    ];
    for (case, meanwhile, rule) in cases {
        let mut rig = rig();
        let digest = rig.dry_run().unwrap();
        let link = rig.link.clone();
        rig.person.meanwhile = Some(Box::new(move || meanwhile(&mut link.0.borrow_mut())));
        let outcome = rig.execute(&digest);
        assert_eq!(refusal(&outcome).rule, rule, "{case}");
        rig.assert_nothing_was_written(case);
        assert!(!rig.store.used.contains(&digest), "{case}");
        assert!(!rig.store.kinds().contains(&"intent"), "{case}");
        assert_eq!(rig.host.released, 1, "{case}");
    }
}

#[test]
fn what_fails_between_the_intent_and_the_write_is_a_refusal_with_the_digest_used() {
    type AfterIntent = fn(&mut Sim);
    let cases: [(&str, AfterIntent, Rule); 3] = [
        // G3.3: the reading straight before the write.
        (
            "G3.3: the voltage sags",
            |sim| sim.voltages.push_back("11.9V".into()),
            Rule::AdapterVoltage,
        ),
        (
            "G3.3: the voltage cannot be read",
            |sim| sim.voltages.push_back("?".into()),
            Rule::AdapterVoltage,
        ),
        // G6.5: something arrives unprompted before the write.
        (
            "G6.5: the line is not idle",
            |sim| sim.noise_after = Some(("ATRV".into(), b"7E8 03 7F 22 78\r".to_vec())),
            Rule::Adapter,
        ),
    ];
    for (case, after_intent, rule) in cases {
        let mut rig = rig();
        let digest = rig.dry_run().unwrap();
        rig.store.on("intent", 0, after_intent);
        let outcome = rig.execute(&digest);
        assert_eq!(refusal(&outcome).rule, rule, "{case}: {outcome:?}");
        rig.assert_nothing_was_written(case);
        // The attempt is used up, and it has an outcome on record.
        assert!(rig.store.used.contains(&digest), "{case}");
        let kinds = rig.store.kinds();
        assert_eq!(kinds.last(), Some(&"outcome"), "{case}");
        let outcome = rig.store.records.last().unwrap();
        assert_eq!(
            outcome.field("outcome"),
            Some(&Field::Text("refused".into())),
            "{case}"
        );
        assert_eq!(
            outcome.field("resolved"),
            Some(&Field::Flag(true)),
            "{case}"
        );
    }
}

#[test]
fn a_plan_is_executed_only_by_the_gate_that_made_it() {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    // A plan confirmed in one gate, handed to another on the same adapter.
    let confirmed = {
        let mut unit = Connected::identify(&mut rig.adapter, rig.unit, &mut rig.store).unwrap();
        let plan = unit
            .plan(
                clear(),
                Value::None,
                &rig.tool,
                &mut rig.host,
                &mut rig.store,
            )
            .unwrap();
        plan.confirm(&digest, &mut rig.store, &mut rig.person)
            .unwrap()
    };
    let other = Connected::identify(&mut rig.adapter, rig.unit, &mut rig.store).unwrap();
    let outcome = other.execute(confirmed, &mut rig.store, &mut rig.host);
    assert_eq!(refusal(&outcome).rule, Rule::Adapter);
    rig.assert_nothing_was_written("a plan of another gate");
    assert!(!rig.store.used.contains(&digest));
}

/// A plan of the unit of `unit`, confirmed against the dry run `digest`.
fn confirmed_in(
    unit: &mut Connected<'_>,
    tool: &Tool,
    host: &mut Computer,
    store: &mut Store,
    person: &mut Person,
    digest: &Digest,
) -> ConfirmedPlan {
    let plan = unit.plan(clear(), Value::None, tool, host, store).unwrap();
    plan.confirm(digest, store, person).unwrap()
}

#[test]
fn a_request_is_the_operation_s_bytes_to_the_planned_unit_and_needs_the_proof_of_its_own_plan() {
    let mut rig = rig();
    let (first, second) = (rig.dry_run().unwrap(), rig.dry_run().unwrap());
    let mut unit = Connected::identify(&mut rig.adapter, rig.unit, &mut rig.store).unwrap();
    let one = confirmed_in(
        &mut unit,
        &rig.tool,
        &mut rig.host,
        &mut rig.store,
        &mut rig.person,
        &first,
    );
    let two = confirmed_in(
        &mut unit,
        &rig.tool,
        &mut rig.host,
        &mut rig.store,
        &mut rig.person,
        &second,
    );
    // The checks of one plan do not make the request of another.
    let checked = unit
        .until_the_intent(&one, &mut rig.store, &mut rig.host)
        .unwrap();
    let refused = WriteRequest::of(&two, checked).unwrap_err();
    assert_eq!(refused.rule, Rule::Adapter);
    assert!(refused.why.contains("another plan"), "{}", refused.why);
    // Its own do: the bytes of the operation on the list, to the unit of the plan,
    // with the window and the cap of the design.
    let checked = unit
        .until_the_intent(&two, &mut rig.store, &mut rig.host)
        .unwrap();
    let request = WriteRequest::of(&two, checked).unwrap();
    assert_eq!(request.bytes(), [0x14, 0xFF, 0xFF, 0xFF]);
    assert_eq!(request.bytes(), clear().kind().request());
    let planned = CanTarget::physical(CanId::new(0x7E0).unwrap(), CanId::new(0x7E8).unwrap());
    assert_eq!(*request.target(), planned.unwrap());
    assert_eq!(request.window(), Duration::from_millis(5100));
    assert_eq!(request.cap(), clear().pending_cap());
    drop(unit);
    // The checks of another gate do not make the request of a plan of this one, even
    // for the same dry run, whose digest the two plans share.
    let third = rig.dry_run().unwrap();
    let mut unit = Connected::identify(&mut rig.adapter, rig.unit, &mut rig.store).unwrap();
    let here = confirmed_in(
        &mut unit,
        &rig.tool,
        &mut rig.host,
        &mut rig.store,
        &mut rig.person,
        &third,
    );
    drop(unit);
    let mut other = Connected::identify(&mut rig.adapter, rig.unit, &mut rig.store).unwrap();
    let there = confirmed_in(
        &mut other,
        &rig.tool,
        &mut rig.host,
        &mut rig.store,
        &mut rig.person,
        &third,
    );
    assert_eq!(here.plan().digest(), there.plan().digest());
    let checked = other
        .until_the_intent(&there, &mut rig.store, &mut rig.host)
        .unwrap();
    let refused = WriteRequest::of(&here, checked).unwrap_err();
    assert!(refused.why.contains("another plan"), "{}", refused.why);
    drop(other);
    // None of it put a write on the bus.
    rig.assert_nothing_was_written("requests made and not sent");
}

#[test]
fn a_unit_of_a_framing_on_raw_can_is_refused_before_anything_is_written() {
    let mut rig = rig();
    let written = rig.sim(|sim| sim.written.len());
    let unit = UnitTarget::raw(
        RawProtocol::HsCan500Kbps29Bit,
        Framing::VolvoP1,
        0x50,
        CanId::extended(0x0120_0021).unwrap(),
    )
    .unwrap();
    let refused = Connected::identify(&mut rig.adapter, unit, &mut rig.store).unwrap_err();
    assert_eq!(refused.rule, Rule::NoOperation);
    assert_eq!(rig.sim(|sim| sim.written.len()), written);
}

#[test]
fn a_person_who_is_not_authenticated_is_not_asked_to_type() {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    rig.person.not_authenticated = Some("sudo is not there".into());
    let outcome = rig.execute(&digest);
    assert_eq!(refusal(&outcome).rule, Rule::Confirmation);
    assert_eq!(refusal(&outcome).why, "sudo is not there");
    assert!(rig.person.asked.is_empty());
    rig.assert_nothing_was_written("not authenticated");
    assert!(!rig.store.used.contains(&digest));
}

#[test]
fn a_digest_that_was_used_up_with_nothing_sent_is_followed_by_another_dry_run() {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    // The voltage sags straight before the write: the intent is on record, the digest
    // is used, and nothing was sent. The unit holds what it held.
    rig.store
        .on("intent", 0, |sim| sim.voltages.push_back("11.9V".into()));
    let outcome = rig.execute(&digest);
    assert_eq!(refusal(&outcome).rule, Rule::AdapterVoltage);
    rig.assert_nothing_was_written("the first attempt");
    assert!(rig.store.used.contains(&digest));
    // The same digest again is refused as used.
    let again = rig.execute(&digest);
    assert_eq!(refusal(&again).rule, Rule::DigestUsed);
    assert!(refusal(&again).why.contains("a digest of its own"));
    rig.assert_nothing_was_written("the used digest");
    // Another dry run of the unchanged unit has another digest, and executes.
    let next = rig.dry_run().unwrap();
    assert_ne!(next, digest);
    assert_eq!(rig.execute(&next), Outcome::Verified);
    assert_eq!(
        writes_on_the_bus(&rig.link),
        [(0x7E0, CLEAR_FRAME.to_vec())]
    );
    // A plan that cannot draw its random value is no plan.
    let mut rig = self::rig();
    rig.store.fail_nonce = true;
    assert_eq!(rig.dry_run().unwrap_err().rule, Rule::Audit);
}

#[test]
fn the_checks_are_made_again_after_the_person_typed_however_long_that_took() {
    // What changes while the person types is found by the checks straight before the
    // write, with the digest unused: a tester that starts, the host's battery, the
    // supply, and a record of a stored code whose status stays as it was.
    type Meanwhile = Box<dyn FnMut(&SimLink, &Rc<RefCell<std::result::Result<Power, String>>>)>;
    let cases: Vec<(&str, Meanwhile, Rule)> = vec![
        (
            "G4.9: a tester starts on the unit's identifier",
            Box::new(|link, _| {
                link.0.borrow_mut().traffic =
                    vec![Traffic::standard(700, 0x7E0, &[0x02, 0x3E, 0x00])]
            }),
            Rule::SecondTester,
        ),
        (
            "G4.9: a tester starts on the functional identifier",
            Box::new(|link, _| {
                link.0.borrow_mut().traffic =
                    vec![Traffic::standard(2400, 0x7DF, &[0x02, 0x01, 0x0C])]
            }),
            Rule::SecondTester,
        ),
        (
            "G3.5: the host's battery runs down",
            Box::new(|_, power| *power.borrow_mut() = Ok(Power::Battery { percent: 20 })),
            Rule::HostPower,
        ),
        (
            "G3.5: the host's power cannot be read any more",
            Box::new(|_, power| *power.borrow_mut() = Err("gone".into())),
            Rule::HostPower,
        ),
        (
            "G3.1: the supply sags in the third reading",
            Box::new(|link, _| {
                let readings = ["12.6V", "12.6V", "12.0V"];
                link.0.borrow_mut().voltages = readings.iter().map(|v| v.to_string()).collect();
            }),
            Rule::AdapterVoltage,
        ),
        (
            "G3.1: the supply is unstable",
            Box::new(|link, _| {
                let readings = ["12.3V", "12.3V", "12.3V", "12.3V", "12.7V"];
                link.0.borrow_mut().voltages = readings.iter().map(|v| v.to_string()).collect();
            }),
            Rule::AdapterVoltage,
        ),
        (
            "G2.4: a snapshot record changes and no status does",
            Box::new(|link, _| {
                let sim = link.0.borrow();
                let unit = &sim.bus.as_ref().unwrap()[0];
                unit.memory.as_ref().unwrap().borrow_mut().snapshots[0].1[3] ^= 0x01;
            }),
            Rule::ValueChanged,
        ),
    ];
    for (case, mut meanwhile, rule) in cases {
        let mut rig = rig();
        let digest = rig.dry_run().unwrap();
        let (link, power) = (rig.link.clone(), Rc::clone(&rig.host.power));
        rig.person.meanwhile = Some(Box::new(move || meanwhile(&link, &power)));
        let outcome = rig.execute(&digest);
        assert_eq!(refusal(&outcome).rule, rule, "{case}: {outcome:?}");
        rig.assert_nothing_was_written(case);
        assert!(!rig.store.used.contains(&digest), "{case}");
        assert!(!rig.store.kinds().contains(&"intent"), "{case}");
        assert_eq!(rig.host.released, 1, "{case}");
    }
    // The order straight before the write: the listen, the session, five voltage
    // readings, the speed, the value, and then the intent.
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    assert_eq!(rig.execute(&digest), Outcome::Verified);
    let kinds = rig.store.kinds();
    let confirmed = kinds.iter().position(|kind| *kind == "confirmed").unwrap();
    let intent = kinds.iter().position(|kind| *kind == "intent").unwrap();
    let between = &kinds[confirmed + 1..intent];
    assert_eq!(between[0], "listen");
    assert_eq!(between.iter().filter(|kind| **kind == "voltage").count(), 5);
    // The session, the control unit voltage, the speed, and the value with its two
    // records.
    assert_eq!(
        between.iter().filter(|kind| **kind == "exchange").count(),
        6
    );
    assert_eq!(kinds[intent + 1], "voltage");
    assert_eq!(kinds[intent + 2], "write");
}

#[test]
fn the_adapter_is_given_back_with_the_timing_the_caller_had() {
    // The caller had adaptive timing off and a response timeout of its own.
    let mut rig = rig();
    rig.adapter.set_adaptive_timing(false).unwrap();
    rig.adapter.set_response_timeout(250).unwrap();
    assert_eq!(rig.run(), Outcome::Verified);
    assert_eq!(rig.sim(|sim| sim.adaptive_timing_mode()), 0);
    let log = rig.sim(|sim| sim.log.clone());
    let write = log.iter().position(|line| line.contains("d:14")).unwrap();
    // Set for the write, and put back after the read back, as the last lines of the
    // sequence.
    assert_eq!(
        log[write - 3..write],
        ["ATAT0|ATSS", "STPTO 5100|ATSS", "ATRV|ATSS"]
    );
    let read_back: Vec<&String> = log[write + 1..]
        .iter()
        .filter(|line| line.contains("d:1902FF"))
        .collect();
    assert_eq!(read_back.len(), 2, "{log:?}");
    assert_eq!(log[log.len() - 2..], ["STPTO 250|ATSS", "ATAT0|ATSS"]);
    // So does an unknown outcome after which the adapter was initialised again, which
    // put its timing to its defaults: the caller's is put back on it.
    let mut rig = self::rig();
    rig.adapter.set_adaptive_timing(false).unwrap();
    rig.adapter.set_response_timeout(250).unwrap();
    let digest = rig.dry_run().unwrap();
    rig.store.on("voltage", 15, |sim| {
        sim.restart_in_request = Some(Duration::from_millis(100))
    });
    match rig.execute(&digest) {
        Outcome::Unknown { .. } => {}
        other => panic!("{other:?}"),
    }
    let log = rig.sim(|sim| sim.log.clone());
    let write = log.iter().position(|line| line.contains("d:14")).unwrap();
    assert!(log[write..].iter().any(|line| line.starts_with("ATWS")));
    assert_eq!(log[log.len() - 2..], ["STPTO 250|ATSS", "ATAT0|ATSS"]);
    assert_eq!(rig.sim(|sim| sim.adaptive_timing_mode()), 0);
    assert!(rig.adapter.voltage().is_ok());
    // A refusal after the timing was set puts it back as well.
    let mut rig = self::rig();
    let digest = rig.dry_run().unwrap();
    rig.store.fail_intent = true;
    assert_eq!(refusal(&rig.execute(&digest)).rule, Rule::Audit);
    assert_eq!(rig.sim(|sim| sim.adaptive_timing_mode()), 1);
    let log = rig.sim(|sim| sim.log.clone());
    assert_eq!(log[log.len() - 2..], ["STPTO 102|ATSS", "ATAT1|ATSS"]);
    // A timeout that cannot be put back is on record, and the driver is stopped: the
    // next caller does not find a timeout it did not set. The read back came before,
    // so the clear is verified all the same.
    let mut rig = self::rig();
    let digest = rig.dry_run().unwrap();
    rig.store.on("intent", 0, |sim| {
        sim.overrides.push(("STPTO102".into(), vec!["?".into()]))
    });
    assert_eq!(rig.execute(&digest), Outcome::Verified);
    let kinds = rig.store.kinds();
    let at = |kind: &str| kinds.iter().rposition(|known| *known == kind).unwrap();
    assert!(at("read-back") < at("restore") && at("restore") < at("outcome"));
    let last = rig.store.records.last().unwrap();
    assert_eq!(last.field("resolved"), Some(&Field::Flag(true)));
    let restore = rig
        .store
        .records
        .iter()
        .find(|record| record.kind == "restore");
    assert_eq!(
        restore.unwrap().field("restored"),
        Some(&Field::Flag(false))
    );
    assert!(matches!(
        rig.adapter.voltage(),
        Err(crate::Error::AdapterReset)
    ));
    assert_eq!(writes_on_the_bus(&rig.link).len(), 1);
}

// ---- what the control unit and the adapter do with the write

/// Runs a dry run and an execute on a unit that treats the clear as `prepare` says.
fn outcome_with(prepare: impl FnOnce(&mut Memory)) -> (Rig, Outcome) {
    let mut rig = rig();
    rig.memory(0, prepare);
    let outcome = rig.run();
    // Whatever happened, the request went out at most once, after its intent.
    let writes = writes_on_the_bus(&rig.link);
    assert!(writes.len() <= 1, "{writes:02X?}");
    assert!(rig.memory(0, |memory| memory.clear_requests) <= 1);
    assert_eq!(rig.memory(1, |memory| memory.clear_requests), 0);
    let intent = rig.store.events.iter().find(|event| event.kind == "intent");
    assert_eq!(intent.map(|event| event.writes_on_the_bus), Some(0));
    assert_eq!(rig.store.kinds().last(), Some(&"outcome"));
    (rig, outcome)
}

#[test]
fn a_negative_response_is_a_rejection_and_the_value_is_read_back_unchanged() {
    for nrc in [0x22, 0x31, 0x33, 0x7F, 0x93, 0x11] {
        let (rig, outcome) = outcome_with(|memory| memory.on_clear = OnClear::Refuses(nrc));
        assert_eq!(
            outcome,
            Outcome::Rejected {
                step: Step::Write,
                nrc,
                read_back: ReadBack::Unchanged
            },
            "{nrc:02X}"
        );
        assert_eq!(rig.memory(0, |memory| memory.cleared), 0);
        assert_eq!(writes_on_the_bus(&rig.link).len(), 1);
    }
}

#[test]
fn response_pending_is_waited_out_and_is_not_a_refusal() {
    // Once, and repeatedly, each inside the adapter's wait after the frame before.
    for pending in [&[400u64][..], &[400, 4_000, 8_000, 12_000]] {
        let (rig, outcome) = outcome_with(|memory| {
            memory.clear_pending_at = pending
                .iter()
                .map(|ms| Duration::from_millis(*ms))
                .collect();
            memory.clear_answers_after = Duration::from_millis(pending[pending.len() - 1] + 3_000);
        });
        assert_eq!(outcome, Outcome::Verified, "{pending:?}");
        assert_eq!(writes_on_the_bus(&rig.link).len(), 1);
    }
}

#[test]
fn a_unit_that_stays_pending_past_the_limit_is_an_unknown_outcome_and_is_read_back() {
    // "Response pending" every four seconds for longer than the operation waits.
    let (rig, outcome) = outcome_with(|memory| {
        memory.clear_pending_at = (1..=12)
            .map(|index| Duration::from_secs(index * 4))
            .collect();
        memory.clear_answers_after = Duration::from_secs(52);
    });
    match outcome {
        Outcome::Unknown {
            step: Step::Write,
            read_back: ReadBack::AsExpected,
            others: None,
            ..
        } => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(writes_on_the_bus(&rig.link).len(), 1);
}

#[test]
fn no_answer_is_an_unknown_outcome_and_the_read_back_says_what_the_unit_holds() {
    let (_, outcome) = outcome_with(|memory| memory.on_clear = OnClear::ClearsInSilence);
    assert_eq!(
        outcome,
        Outcome::Unknown {
            step: Step::Write,
            what: "no answer to the write arrived",
            read_back: ReadBack::AsExpected,
            others: None
        }
    );
    let (rig, outcome) = outcome_with(|memory| memory.on_clear = OnClear::Ignores);
    assert_eq!(
        outcome,
        Outcome::Unknown {
            step: Step::Write,
            what: "no answer to the write arrived",
            read_back: ReadBack::Unchanged,
            others: None
        }
    );
    // The gate let the unit's own limit pass before it read back.
    let records = &rig.store.records;
    let write = records
        .iter()
        .position(|record| record.kind == "write")
        .unwrap();
    assert_eq!(records[write + 1].kind, "exchange");
}

#[test]
fn an_answer_that_comes_after_the_adapter_stopped_listening_is_an_unknown_outcome() {
    let (_, outcome) = outcome_with(|memory| {
        memory.clear_answers_after = Duration::from_millis(6_000);
    });
    match outcome {
        Outcome::Unknown {
            read_back: ReadBack::AsExpected,
            what: "no answer to the write arrived",
            ..
        } => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_confirmed_clear_that_left_codes_stored_is_a_mismatch_and_is_not_repeated() {
    // The unit confirms and holds what it held.
    let (_, outcome) = outcome_with(|memory| memory.on_clear = OnClear::ConfirmsAndKeeps);
    assert_eq!(
        outcome,
        Outcome::Mismatch {
            read_back: ReadBack::Unchanged
        }
    );
    // The fault is still present: the code is stored again at once.
    let (rig, outcome) = outcome_with(|memory| memory.still_present.push((STORED.0, 0x2B)));
    let expected = vec![
        0x59, 0x02, 0xFF, 0x01, 0x23, 0x45, 0x2B, 0x0A, 0xBC, 0xDE, 0x50,
    ];
    assert_eq!(
        outcome,
        Outcome::Mismatch {
            read_back: ReadBack::Other(expected)
        }
    );
    assert_eq!(rig.memory(0, |memory| memory.cleared), 1);
}

#[test]
fn a_read_back_that_fails_is_an_unknown_outcome_that_stays_unresolved() {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    // After the write is on record, the unit stops answering the read of its codes.
    rig.store.on("write", 0, |sim| {
        sim.bus.as_mut().unwrap()[0].memory = None;
    });
    let outcome = rig.execute(&digest);
    match &outcome {
        Outcome::Unknown {
            read_back: ReadBack::Unreadable(why),
            what,
            ..
        } => {
            assert!(what.contains("could not be read back"), "{what}");
            assert!(why.contains("did not answer"), "{why}");
        }
        other => panic!("{other:?}"),
    }
    let last = rig.store.records.last().unwrap();
    assert_eq!(last.kind, "outcome");
    assert_eq!(last.field("resolved"), Some(&Field::Flag(false)));
}

#[test]
fn a_frame_from_another_identifier_in_the_answer_is_an_unknown_outcome() {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    rig.store.on("intent", 0, |sim| {
        sim.ignore_filters = true;
        sim.chatter = vec![(0x7E9, vec![0x01, 0x54, 0, 0, 0, 0, 0, 0])];
    });
    rig.store.on("write", 0, |sim| {
        sim.ignore_filters = false;
        sim.chatter.clear();
    });
    let outcome = rig.execute(&digest);
    assert_eq!(
        outcome,
        Outcome::Unknown {
            step: Step::Write,
            what: "a frame from an identifier that is not the control unit's",
            read_back: ReadBack::AsExpected,
            others: None
        }
    );
    assert_eq!(writes_on_the_bus(&rig.link).len(), 1);
}

#[test]
fn an_error_message_of_the_adapter_in_answer_to_the_write_is_an_unknown_outcome() {
    for fault in ["CAN ERROR", "BUS BUSY", "BUFFER FULL"] {
        let mut rig = rig();
        let digest = rig.dry_run().unwrap();
        rig.store
            .on("intent", 0, move |sim| sim.fault_line = Some(fault));
        rig.store.on("write", 0, |sim| sim.fault_line = None);
        let outcome = rig.execute(&digest);
        match outcome {
            // A frame line stands first in such a reply, and a first line of hex
            // digits has the units on the functional address read as well.
            Outcome::Unknown {
                read_back: ReadBack::AsExpected,
                ..
            } => {}
            other => panic!("{fault}: {other:?}"),
        }
        assert_eq!(writes_on_the_bus(&rig.link).len(), 1, "{fault}");
    }
}

/// How long after the write was on record the first read of the read back was made.
fn read_back_after(rig: &Rig) -> Duration {
    let events = &rig.store.events;
    let write = events
        .iter()
        .position(|event| event.kind == "write")
        .unwrap();
    let read = events[write..]
        .iter()
        .find(|event| event.kind == "exchange")
        .expect("a read back");
    read.at - events[write].at
}

#[test]
fn an_unknown_outcome_is_read_back_only_after_the_unit_has_had_its_whole_limit() {
    // In each case the unit is still at work on the clear when the reply ends, and
    // finishes it later. A read back made at once would find the old value, record
    // the write as not having taken effect and lift the block on the vehicle.
    type Prepare = fn(&mut Rig);
    let cases: [(&str, Prepare); 5] = [
        ("pending answers past the host's limit", |rig| {
            rig.memory(0, |memory| {
                memory.clear_pending_at = (1..=12).map(|n| Duration::from_secs(n * 4)).collect();
                memory.clear_answers_after = Duration::from_secs(52);
            })
        }),
        ("a frame of another unit beside a pending answer", |rig| {
            rig.memory(0, |memory| {
                memory.clear_pending_at = vec![Duration::from_millis(200)];
                memory.clear_answers_after = Duration::from_secs(20);
            });
            rig.store.on("intent", 0, |sim| {
                sim.ignore_filters = true;
                sim.chatter = vec![(0x7E9, vec![0x01, 0x54, 0, 0, 0, 0, 0, 0])];
            });
            rig.store.on("write", 0, |sim| {
                sim.ignore_filters = false;
                sim.chatter.clear();
            });
        }),
        ("an error message of the adapter", |rig| {
            rig.memory(0, |memory| {
                memory.clear_answers_after = Duration::from_secs(20)
            });
            rig.store
                .on("intent", 0, |sim| sim.fault_line = Some("CAN ERROR"));
            rig.store.on("write", 0, |sim| sim.fault_line = None);
        }),
        ("an adapter that restarts after it transmitted", |rig| {
            rig.memory(0, |memory| {
                memory.clear_answers_after = Duration::from_secs(20)
            });
            rig.store.on("voltage", 15, |sim| {
                sim.restart_in_request = Some(Duration::from_millis(100))
            });
        }),
        ("no answer in the adapter's window", |rig| {
            rig.memory(0, |memory| {
                memory.on_clear = OnClear::ClearsInSilence;
                memory.clear_answers_after = Duration::from_secs(20);
            })
        }),
    ];
    for (case, prepare) in cases {
        let mut rig = rig();
        let digest = rig.dry_run().unwrap();
        prepare(&mut rig);
        let outcome = rig.execute(&digest);
        match &outcome {
            Outcome::Unknown {
                read_back: ReadBack::AsExpected,
                ..
            } => {}
            other => panic!("{case}: {other:?}"),
        }
        // The request went out once, the unit cleared once, and the read back came
        // after the operation's whole limit.
        assert_eq!(
            writes_on_the_bus(&rig.link),
            [(0x7E0, CLEAR_FRAME.to_vec())],
            "{case}"
        );
        assert_eq!(
            rig.memory(0, |memory| (memory.clear_requests, memory.cleared)),
            (1, 1),
            "{case}"
        );
        assert!(
            read_back_after(&rig) >= clear().pending_cap(),
            "{case}: {:?}",
            read_back_after(&rig)
        );
        let last = rig.store.records.last().unwrap();
        assert_eq!(last.field("resolved"), Some(&Field::Flag(true)), "{case}");
        // The read back is on record once.
        let read_backs = rig
            .store
            .kinds()
            .iter()
            .filter(|kind| **kind == "read-back")
            .count();
        assert_eq!(read_backs, 1, "{case}");
    }
    // An answer of the unit itself is read back at once: the first read of the read
    // back is done within one window of the adapter after the write.
    let mut rig = self::rig();
    assert_eq!(rig.run(), Outcome::Verified);
    assert!(
        read_back_after(&rig) < Duration::from_millis(5100) * 2,
        "{:?}",
        read_back_after(&rig)
    );
}

#[test]
fn the_host_waits_for_an_answer_up_to_the_limit_and_for_the_adapter_to_finish() {
    // The unit says "response pending" every four seconds and then answers. Up to the
    // operation's limit of 30 s the answer is taken: the adapter needs its window
    // after it to return its prompt, and the host gives it that. The host's limit is
    // the cap, one window and its slack of 2 s, 37.1 s in all: an answer at 31 s,
    // whose prompt comes at 36.1 s, is taken as well. Without the slack it would not.
    let answered_at = |seconds: u64| {
        let mut rig = rig();
        rig.memory(0, |memory| {
            memory.clear_pending_at = (1..seconds.div_ceil(4))
                .map(|n| Duration::from_secs(n * 4))
                .collect();
            memory.clear_answers_after = Duration::from_secs(seconds);
        });
        rig.run()
    };
    for seconds in [3, 24, 26, 29, 30, 31] {
        assert_eq!(answered_at(seconds), Outcome::Verified, "{seconds} s");
    }
    // Past the limit the host gives up, and the outcome is not known from the answer.
    for seconds in [33, 40] {
        match answered_at(seconds) {
            Outcome::Unknown {
                what,
                read_back: ReadBack::AsExpected,
                ..
            } => assert_eq!(what, "no prompt from the adapter in time", "{seconds} s"),
            other => panic!("{seconds} s: {other:?}"),
        }
    }
}

#[test]
fn a_unit_still_at_work_when_the_host_gives_up_is_not_recorded_as_unchanged() {
    // A unit at work on the clear for 90 s, which says "response pending" every four
    // seconds and answers reads as usual meanwhile. The host gives up at 37.1 s, gives
    // the unit its limit of 30 s and reads back at about 67 s: the old value. Taken
    // as an outcome, that would lift the block on the vehicle, and the unit clears
    // afterwards.
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    rig.memory(0, |memory| {
        memory.clear_pending_at = (1..=22).map(|n| Duration::from_secs(n * 4)).collect();
        memory.clear_answers_after = Duration::from_secs(90);
    });
    let outcome = rig.execute(&digest);
    assert_eq!(
        outcome,
        Outcome::Unknown {
            step: Step::Write,
            what: "no prompt from the adapter in time",
            read_back: ReadBack::UnchangedTooSoon,
            others: None,
        }
    );
    let after = read_back_after(&rig);
    assert!(
        after >= clear().pending_cap() && after < Duration::from_secs(90),
        "{after:?}"
    );
    assert_eq!(rig.memory(0, |memory| memory.cleared), 0);
    // The record keeps what the adapter printed before the host gave up, the unit's
    // "response pending" among it, and the read back and the outcome are not
    // resolved: the vehicle stays blocked until `resolve` has read it again.
    let write = rig
        .store
        .records
        .iter()
        .find(|record| record.kind == "write")
        .unwrap();
    match write.field("reply") {
        Some(Field::Text(reply)) => assert!(reply.contains("7F1478"), "{reply}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(write.field("unit_may_be_at_work"), Some(&Field::Flag(true)));
    let read_back = rig
        .store
        .records
        .iter()
        .rfind(|record| record.kind == "read-back")
        .unwrap();
    assert_eq!(read_back.field("resolved"), Some(&Field::Flag(false)));
    let last = rig.store.records.last().unwrap();
    assert_eq!(last.kind, "outcome");
    assert_eq!(last.field("resolved"), Some(&Field::Flag(false)));
    // Read again once the unit is done, the value is the cleared one.
    rig.adapter.stay_idle_for(Duration::from_secs(30)).unwrap();
    let saved = rig.store.dry_runs[&digest].saved.clone();
    let vin = String::from_utf8(NUMBER.to_vec()).unwrap();
    let found = resolve(&mut rig.adapter, rig.unit, &vin, &saved, &mut rig.store)
        .unwrap()
        .found;
    assert_eq!(found, ReadBack::AsExpected);
    assert_eq!(rig.memory(0, |memory| memory.cleared), 1);
    assert_eq!(writes_on_the_bus(&rig.link).len(), 1);
    // The same unit, and an adapter that restarts 10 s into the write, after the
    // unit has said "response pending": what the adapter does is no sign that the
    // unit is done, and an unchanged value is no outcome either.
    let mut rig = self::rig();
    let digest = rig.dry_run().unwrap();
    rig.memory(0, |memory| {
        memory.clear_pending_at = (1..=22).map(|n| Duration::from_secs(n * 4)).collect();
        memory.clear_answers_after = Duration::from_secs(90);
    });
    rig.store.on("voltage", 15, |sim| {
        sim.restart_in_request = Some(Duration::from_secs(10))
    });
    match rig.execute(&digest) {
        Outcome::Unknown {
            read_back: ReadBack::UnchangedTooSoon,
            ..
        } => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(rig.memory(0, |memory| memory.cleared), 0);
    let last = rig.store.records.last().unwrap();
    assert_eq!(last.field("resolved"), Some(&Field::Flag(false)));
}

#[test]
fn a_unit_that_says_it_needs_more_time_last_is_not_recorded_as_unchanged_either() {
    // The adapter handles "response pending" itself and waits less after it than the
    // unit takes, so its reply ends with the `OK` and the pending answer last. The
    // unit does not clear: read back unchanged, that is no outcome either.
    let mut rig = rig();
    rig.sim(|sim| sim.pending_wait = Some(Duration::from_millis(500)));
    rig.memory(0, |memory| {
        memory.on_clear = OnClear::Ignores;
        memory.clear_pending_at = vec![Duration::from_millis(300)];
    });
    match rig.run() {
        Outcome::Unknown {
            what,
            read_back: ReadBack::UnchangedTooSoon,
            ..
        } => assert!(what.contains("asked for more time"), "{what}"),
        other => panic!("{other:?}"),
    }
    let last = rig.store.records.last().unwrap();
    assert_eq!(last.field("resolved"), Some(&Field::Flag(false)));
    // A unit that does not answer at all, and holds what it held, has an outcome.
    let mut rig = self::rig();
    rig.memory(0, |memory| memory.on_clear = OnClear::Ignores);
    match rig.run() {
        Outcome::Unknown {
            read_back: ReadBack::Unchanged,
            ..
        } => {}
        other => panic!("{other:?}"),
    }
    let last = rig.store.records.last().unwrap();
    assert_eq!(last.field("resolved"), Some(&Field::Flag(true)));
}

#[test]
fn an_adapter_or_a_unit_that_behaves_another_way_the_manual_allows_is_never_verified_wrongly() {
    // The adapter handles "response pending" itself and waits less after it than the
    // unit takes (programmable parameter 2A, bit 2): the answer is not heard.
    let mut rig = rig();
    rig.sim(|sim| sim.pending_wait = Some(Duration::from_millis(500)));
    rig.memory(0, |memory| {
        memory.clear_pending_at = vec![Duration::from_millis(300)];
        memory.clear_answers_after = Duration::from_secs(3);
    });
    match rig.run() {
        Outcome::Unknown {
            what,
            read_back: ReadBack::AsExpected,
            ..
        } => assert!(what.contains("asked for more time"), "{what}"),
        other => panic!("{other:?}"),
    }
    assert!(read_back_after(&rig) >= clear().pending_cap());
    // A unit that is still at work when its limit has passed, and answers reads with
    // "busy" until it is done: the read back fails, and the write stays unresolved.
    let mut rig = self::rig();
    rig.memory(0, |memory| {
        memory.on_clear = OnClear::ClearsInSilence;
        memory.clear_answers_after = Duration::from_secs(120);
        memory.busy_while_clearing = true;
    });
    match rig.run() {
        Outcome::Unknown {
            read_back: ReadBack::Unreadable(why),
            ..
        } => assert!(why.contains("negative response code 21"), "{why}"),
        other => panic!("{other:?}"),
    }
    let last = rig.store.records.last().unwrap();
    assert_eq!(last.field("resolved"), Some(&Field::Flag(false)));
    // A unit that supports four of the status bits: its codes are listed with those
    // bits, and a cleared code is not listed at all.
    let mut rig = self::rig();
    rig.memory(0, |memory| memory.availability = 0x0F);
    assert_eq!(rig.run(), Outcome::Verified);
    let saved = rig.store.dry_runs.values().next().unwrap().saved.clone();
    assert!(saved
        .windows(4)
        .any(|part| part == [0x59, 0x02, 0x0F, 0x01]));
}

// ---- restarts and lost characters

/// The number of the write line in an undisturbed session, counted as the simulator
/// counts lines, and the line as it is written.
fn the_write_line() -> (usize, String) {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    let seen = Rc::new(RefCell::new(None));
    let noted = Rc::clone(&seen);
    // Five voltage readings in the dry run, five in the plan of the execute and five
    // straight before the write. The line after the next reading, which follows the
    // intent, is the write.
    rig.store.on("voltage", 15, move |sim| {
        *noted.borrow_mut() = Some(sim.lines_written());
    });
    assert_eq!(rig.execute(&digest), Outcome::Verified);
    let line = rig.sim(|sim| sim.log.iter().find(|line| line.contains("d:14")).cloned());
    let number = seen.borrow().unwrap();
    (number, line.unwrap())
}

#[test]
fn a_restart_at_any_byte_of_the_write_line_transmits_nothing_and_is_never_retried() {
    let (number, line) = the_write_line();
    assert_eq!(line, "STPX h:7E0, d:14FFFFFF|ATSS");
    let mut outcomes = HashMap::new();
    // The line as written has its carriage return after it: one byte more.
    for lost in 0..=line.len() + 1 {
        let case = format!("{lost} bytes lost");
        let mut rig = rig();
        let digest = rig.dry_run().unwrap();
        rig.store.on("intent", 0, move |sim| {
            sim.restart_at = Some((number, 0, STREAM_BYTE_TIME * lost as u32));
        });
        let outcome = rig.execute(&digest);
        assert!(rig.sim(|sim| sim.restart_at.is_none()), "{case}");
        // Nothing reached the bus that writes, on any identifier, and no unit cleared.
        rig.assert_nothing_was_written(&case);
        let name = match &outcome {
            // The adapter read the whole line and refused it.
            Outcome::Refused(refusal) => {
                assert_eq!(refusal.rule, Rule::AdapterRestarted, "{case}");
                assert_eq!(lost, 0, "{case}");
                "refused"
            }
            // It read a part, or nothing: not known from the reply, and the read back
            // through the adapter, initialised again, says the unit holds what it held.
            // The adapter restarted, so that is too soon to be an outcome.
            Outcome::Unknown {
                read_back: ReadBack::UnchangedTooSoon,
                others: None,
                ..
            } => {
                assert!(lost > 0, "{case}");
                "unknown, read back unchanged"
            }
            other => panic!("{case}: {other:?}"),
        };
        *outcomes.entry(name).or_insert(0) += 1;
        // The line was written once.
        let written = rig.sim(|sim| String::from_utf8_lossy(&sim.written).into_owned());
        assert_eq!(written.matches("d:14FFFFFF").count(), 1, "{case}");
        assert!(rig.store.used.contains(&digest), "{case}");
        assert_eq!(rig.store.kinds().last(), Some(&"outcome"), "{case}");
    }
    assert_eq!(outcomes["refused"], 1);
    assert_eq!(outcomes["unknown, read back unchanged"], line.len() + 1);
}

#[test]
fn a_restart_banner_in_place_of_the_reply_is_an_unknown_outcome() {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    rig.store.on("intent", 0, |sim| {
        sim.restart_on = Some("STPXH:7E0,D:14FFFFFF".into());
    });
    let outcome = rig.execute(&digest);
    // A restarted adapter is no sign that the unit is done: an unchanged value is no
    // outcome yet.
    match outcome {
        Outcome::Unknown {
            read_back: ReadBack::UnchangedTooSoon,
            ..
        } => {}
        other => panic!("{other:?}"),
    }
    rig.assert_nothing_was_written("a banner");
}

#[test]
fn the_cable_pulled_as_the_line_is_written_is_an_unknown_outcome_with_no_read_back() {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    // The write to the serial link fails for the line after the voltage reading.
    rig.store
        .on("voltage", 15, |sim| sim.fail_next_write = true);
    let outcome = rig.execute(&digest);
    match &outcome {
        Outcome::Unknown {
            what, read_back, ..
        } => {
            assert!(
                what.contains("could not be handed to the serial link"),
                "{what}"
            );
            // The adapter is initialised again and answers, since only that one write
            // failed: the read back works. No prompt came, so the unit may have been
            // at work on the line, and an unchanged value is no outcome.
            assert_eq!(*read_back, ReadBack::UnchangedTooSoon);
        }
        other => panic!("{other:?}"),
    }
    rig.assert_nothing_was_written("the cable");
}

#[test]
fn known_limitation_characters_lost_from_the_middle_of_the_write_line_are_another_request() {
    // `docs/write-gate.md`, decision D6, and #100. The digits `14` never arrive: the
    // adapter has not restarted, so it runs what is left and its reply is whole.
    let (number, line) = the_write_line();
    let at = line.find("14FFFFFF").unwrap();
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    rig.store.on("intent", 0, move |sim| {
        sim.lose_from_line = Some((number, at..at + 2));
    });
    let outcome = rig.execute(&digest);
    // What went out is not the planned request, and the gate cannot see that. It sees
    // that nothing answered, calls the outcome unknown and reads back.
    assert_eq!(
        writes_on_the_bus(&rig.link),
        [(0x7E0, vec![0x03, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0])]
    );
    assert_eq!(
        outcome,
        Outcome::Unknown {
            step: Step::Write,
            what: "no answer to the write arrived",
            read_back: ReadBack::Unchanged,
            others: None
        }
    );
    assert_eq!(rig.clears(), (0, 0));
}

#[test]
fn hex_digits_echoed_by_a_restarted_adapter_have_every_unit_on_the_functional_address_read() {
    // A restarted adapter that received only the digits of the request runs them on
    // the functional address. The simulator is told what such an adapter prints, and
    // the test does to the units what the broadcast would do.
    let (number, _) = the_write_line();
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    rig.store.on("intent", 0, move |sim| {
        sim.replace_reply_of_line =
            Some((number, b"14FFFFFF\r7E8 01 54 \r7E9 01 54 \r\r>".to_vec()));
        for unit in sim.bus.as_ref().unwrap() {
            let mut memory = unit.memory.as_ref().unwrap().borrow_mut();
            for (_, status) in &mut memory.codes {
                *status = 0x50;
            }
        }
    });
    let outcome = rig.execute(&digest);
    match outcome {
        Outcome::Unknown {
            step: Step::Write,
            read_back: ReadBack::AsExpected,
            others: Some(Ok(others)),
            ..
        } => {
            assert_eq!(
                others,
                [
                    OtherUnit {
                        id: 0x7E8,
                        stored_codes: Ok(0)
                    },
                    OtherUnit {
                        id: 0x7E9,
                        stored_codes: Ok(0)
                    }
                ]
            );
        }
        other => panic!("{other:?}"),
    }
    // After the reply the adapter was initialised again and only read from.
    let written = rig.sim(|sim| String::from_utf8_lossy(&sim.written).into_owned());
    let (_, after) = written.split_once("d:14FFFFFF").unwrap();
    assert!(after.contains("ATWS\r"));
    let requests: Vec<&str> = after
        .split('\r')
        .filter(|line| line.starts_with("STPX"))
        .collect();
    assert!(requests.len() >= 3, "{requests:?}");
    for line in requests {
        assert!(line.contains("d:1902FF"), "{line}");
    }
}

// ---- resolve

#[test]
fn resolve_reads_the_value_back_against_the_saved_one_and_sends_only_reads() {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    let saved = rig.store.dry_runs[&digest].saved.clone();
    let vin = String::from_utf8(NUMBER.to_vec()).unwrap();
    let resolve = |rig: &mut Rig| {
        resolve(&mut rig.adapter, rig.unit, &vin, &saved, &mut rig.store)
            .unwrap()
            .found
    };
    assert_eq!(resolve(&mut rig), ReadBack::Unchanged);
    rig.memory(0, |memory| memory.codes[0].1 = 0x50);
    assert_eq!(resolve(&mut rig), ReadBack::AsExpected);
    rig.memory(0, |memory| memory.codes[0].1 = 0x08);
    assert!(matches!(resolve(&mut rig), ReadBack::Other(_)));
    rig.assert_nothing_was_written("resolve");
    let last = rig.store.records.last().unwrap();
    assert_eq!(last.kind, "resolved");
    // A saved value this tool did not write resolves nothing.
    let unit = Connected::identify(&mut rig.adapter, rig.unit, &mut rig.store).unwrap();
    let found = unit.resolve(b"something else", &mut rig.store).found;
    assert!(matches!(found, ReadBack::Unreadable(_)));
    // An unresolved write does not stand in the way of resolving it.
    rig.store.unresolved = Some("a record".into());
    assert_eq!(
        resolve(&mut rig),
        ReadBack::Other(vec![
            0x59, 0x02, 0xFF, 0x01, 0x23, 0x45, 0x08, 0x0A, 0xBC, 0xDE, 0x50
        ])
    );
    // The record of another vehicle is not resolved on this one.
    let other = String::from_utf8(OTHER_NUMBER.to_vec()).unwrap();
    let refused = super::resolve(&mut rig.adapter, rig.unit, &other, &saved, &mut rig.store);
    assert_eq!(refused.unwrap_err().rule, Rule::Vehicle);
    rig.assert_nothing_was_written("resolve");
}

// ---- any interleaving of faults

/// A small fixed-seed generator, so a failure can be replayed.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
}

#[test]
fn whatever_faults_are_combined_a_write_goes_out_at_most_once_and_only_after_everything() {
    let (write_line, _) = the_write_line();
    let on_clear = [
        OnClear::Clears,
        OnClear::Refuses(0x22),
        OnClear::ClearsInSilence,
        OnClear::Ignores,
        OnClear::ConfirmsAndKeeps,
    ];
    let mut random = Random(0x5EED_1234_ABCD_0001);
    let (mut sent, mut verified, mut refused) = (0, 0, 0);
    for round in 0..400 {
        let mut rig = rig();
        let digest = rig.dry_run().unwrap();
        // Up to three faults: violations of a requirement before the execute, a record
        // that cannot be appended, a restart at some byte of some line of the execute,
        // and a unit that does something else with the clear.
        let mut violated = Vec::new();
        let mut restart = None;
        for _ in 0..random.below(4) {
            match random.below(4) {
                0 => {
                    let (case, spoil, _) = EXECUTE_CASES[random.below(EXECUTE_CASES.len())];
                    spoil(&mut rig);
                    violated.push(case);
                }
                1 => {
                    let kinds = [
                        "exchange",
                        "voltage",
                        "listen",
                        "identity",
                        "plan",
                        "confirmed",
                    ];
                    let kind = kinds[random.below(kinds.len())];
                    rig.store.fail_on = Some(kind);
                    violated.push(kind);
                }
                2 => {
                    let line = rig.sim(|sim| sim.lines_written()) + random.below(110);
                    let lost = random.below(40) as u32;
                    rig.sim(|sim| sim.restart_at = Some((line, 0, STREAM_BYTE_TIME * lost)));
                    restart = Some(line);
                }
                _ => {
                    let behaviour = on_clear[random.below(on_clear.len())];
                    rig.memory(0, |memory| memory.on_clear = behaviour);
                }
            }
        }
        // A restart on a line before the write stops the sequence there, and one on
        // the write line keeps the request from the bus. One on a later line comes
        // after the write.
        if restart.is_some_and(|line| line <= write_line) {
            violated.push("a restart up to the write line");
        }
        let case = format!("round {round}: {violated:?}");
        let outcome = rig.execute(&digest);
        let writes = writes_on_the_bus(&rig.link);
        // At most the one planned frame, to the one unit, and never to another.
        assert!(writes.len() <= 1, "{case}: {writes:02X?}");
        assert_eq!(rig.memory(1, |memory| memory.clear_requests), 0, "{case}");
        if let Some(write) = writes.first() {
            assert_eq!(*write, (0x7E0, CLEAR_FRAME.to_vec()), "{case}");
            // Its intent was on record before it was on the bus, and nothing that was
            // violated let it through.
            let intent = rig.store.events.iter().find(|event| event.kind == "intent");
            assert_eq!(
                intent.map(|event| event.writes_on_the_bus),
                Some(0),
                "{case}"
            );
            assert!(violated.is_empty(), "{case}: {outcome:?}");
            assert!(rig.store.used.contains(&digest), "{case}");
            assert!(!matches!(outcome, Outcome::Refused(_)), "{case}");
            sent += 1;
        } else {
            assert_eq!(rig.clears(), (0, 0), "{case}");
            assert!(
                matches!(outcome, Outcome::Refused(_) | Outcome::Unknown { .. }),
                "{case}: {outcome:?}"
            );
            refused += 1;
        }
        if outcome == Outcome::Verified {
            assert!(
                violated.is_empty() && rig.memory(0, |memory| memory.cleared) == 1,
                "{case}"
            );
            verified += 1;
        }
    }
    // The rounds cover all three ends.
    assert!(
        sent > 20 && verified > 5 && refused > 100,
        "{sent} {verified} {refused}"
    );
}

#[test]
fn an_error_in_words_quotes_nothing_the_adapter_printed() {
    use crate::error::{Error, Fault};
    let secret = "ZZZS1MULATEDZZZZZ";
    let errors = [
        Error::UnexpectedReply {
            command: "ATRV".into(),
            reply: secret.into(),
        },
        Error::Timeout {
            command: secret.into(),
        },
        Error::Reassembly(secret.into()),
        Error::FramingUnproven(secret.into()),
        Error::InvalidCommand(secret.into()),
        Error::FlowControlOverflow(secret.into()),
        Error::LongRequestUnanswered(secret.into()),
        Error::Fault {
            command: secret.into(),
            fault: Fault::CanError,
        },
        Error::AdapterReset,
    ];
    for error in errors {
        let words = super::gate::in_words(&error);
        assert!(!words.contains(secret), "{words}");
        assert!(!words.is_empty());
    }
}

/// What reaches the bus, and how the gate ends, when the characters `lost` of the
/// write line never arrive at an adapter that has not restarted.
fn with_characters_lost(
    number: usize,
    lost: std::ops::Range<usize>,
) -> (Vec<(u32, Vec<u8>)>, Outcome) {
    let mut rig = rig();
    let digest = rig.dry_run().unwrap();
    rig.store.on("intent", 0, move |sim| {
        sim.lose_from_line = Some((number, lost.clone()));
    });
    let outcome = rig.execute(&digest);
    (writes_on_the_bus(&rig.link), outcome)
}

#[test]
fn every_run_of_characters_lost_from_the_write_line_is_the_clear_nothing_or_a_listed_request() {
    // `docs/write-gate.md`, G6 and decision D6, and #100: what a run of characters
    // lost from the write line makes of it on the simulated adapter, for every run of
    // every length. Either the clear itself goes out to the target, or nothing goes
    // out (the adapter refuses what is left, or what is left sends nothing), or
    // another request goes out, and every such request is in the list written out
    // here and in the document, with the identifier it goes to. Losses in two or more
    // places of one line are not gone through.
    let (number, line) = the_write_line();
    assert_eq!(line, "STPX h:7E0, d:14FFFFFF|ATSS");
    let mut others = std::collections::BTreeMap::new();
    let (mut clears, mut nothing) = (0, 0);
    for start in 0..line.len() {
        for end in start + 1..=line.len() {
            let (writes, outcome) = with_characters_lost(number, start..end);
            let case = format!("`{}` at {start}", &line[start..end]);
            assert!(writes.len() <= 1, "{case}: {writes:02X?}");
            match writes.first() {
                None => {
                    nothing += 1;
                    assert!(
                        matches!(outcome, Outcome::Refused(_) | Outcome::Unknown { .. }),
                        "{case}: {outcome:?}"
                    );
                }
                Some((0x7E0, frame)) if frame[..] == CLEAR_FRAME => clears += 1,
                Some((id, frame)) => {
                    // Never taken for the clear: the outcome is not `Verified`.
                    assert_ne!(outcome, Outcome::Verified, "{case}");
                    // A single frame: its length, then the request.
                    assert_eq!(frame[0] >> 4, 0, "{case}: {frame:02X?}");
                    let request = &frame[1..=usize::from(frame[0])];
                    let digits: Vec<String> = request.iter().map(|b| format!("{b:02X}")).collect();
                    others
                        .entry(format!("{id:03X}: {}", digits.join(" ")))
                        .or_insert_with(Vec::new)
                        .push(case);
                }
            }
        }
    }
    let listed: Vec<&str> = others.keys().map(String::as_str).collect();
    assert_eq!(listed, LOST_CHARACTER_REQUESTS, "{others:#?}");
    assert!(clears > 0 && nothing > 0, "{clears} {nothing}");
    // The document names each, with the identifier it goes to.
    let document = include_str!("../../../../docs/write-gate.md");
    for request in LOST_CHARACTER_REQUESTS {
        let (id, bytes) = request.split_once(": ").unwrap();
        assert!(
            document.contains(&format!("`{bytes}` to {id}")),
            "`{bytes}` to {id} is not in docs/write-gate.md"
        );
    }
}

/// Every request other than the clear that a run of characters lost from the write
/// line puts on the simulated bus: the identifier and the request. Each goes to the
/// target, whose identifier the adapter has from the setup of the reads before
/// (`ATSH`), whether the line still names it or not. `docs/write-gate.md`, G6, says
/// what each is.
const LOST_CHARACTER_REQUESTS: [&str; 10] = [
    "7E0: 14",
    "7E0: 14 FF",
    "7E0: 14 FF FF",
    "7E0: 1F",
    "7E0: 1F FF",
    "7E0: 1F FF FF",
    "7E0: 4F FF FF",
    "7E0: FF",
    "7E0: FF FF",
    "7E0: FF FF FF",
];

#[test]
fn the_record_keeps_what_a_failed_read_quoted_and_the_refusal_does_not() {
    // A reply to the read of F190 that the driver does not accept: frames made up for
    // the test (Q is not allowed in a vehicle identification number), then `NO DATA`.
    let frames = "7E8 8 10 14 62 F1 90 51 51 51";
    let mut rig = rig_with(|sim| {
        sim.overrides
            .push(("22F190".into(), vec![frames.into(), "NO DATA".into()]))
    });
    let result = rig.dry_run();
    let exchange = rig
        .store
        .records
        .iter()
        .find(|record| {
            record.kind == "exchange"
                && record.field("request") == Some(&Field::Bytes(vec![0x22, 0xF1, 0x90]))
        })
        .unwrap();
    // The record store is under the git-ignored `local/`: it keeps the reply whole.
    match exchange.field("error") {
        Some(Field::Text(error)) => {
            assert!(error.contains(&format!("`{frames} | NO DATA`")), "{error}")
        }
        other => panic!("{other:?}"),
    }
    // What is shown to the person quotes none of it.
    let Err(refusal) = result else {
        panic!("a dry run whose read of F190 failed was not refused");
    };
    let shown = refusal.why;
    assert!(!shown.contains("51 51"), "{shown}");
    for record in rig
        .store
        .records
        .iter()
        .filter(|record| record.kind == "refused")
    {
        match record.field("why") {
            Some(Field::Text(why)) => assert!(!why.contains("51 51"), "{why}"),
            other => panic!("{other:?}"),
        }
    }
}
