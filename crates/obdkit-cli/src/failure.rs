//! Why a command did not succeed, in words for the person who ran it.

use crate::privacy::Privacy;
use obdkit_stn::Fault;

/// The kind of a [`Failure`], which decides the exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The arguments do not make a command.
    Usage,
    /// A file could not be read, or a request cannot be built from what was asked.
    Input,
    /// The serial port could not be found or opened.
    Port,
    /// The adapter restarted and lost its settings.
    AdapterRestart,
    /// The adapter could not use the CAN bus.
    CanError,
    /// The adapter did not answer the host in time.
    Timeout,
    /// The driver refused a request because the framing is not proven, and the proving
    /// read did not prove it.
    FramingUnproven,
    /// The driver failed in another way.
    Driver,
    /// A control unit refused, or its answer could not be used.
    Answer,
    /// Nothing answered.
    NoAnswer,
    /// Some of the reads failed. The report was printed and says which.
    Partial,
    /// The sanctions file does not allow what was asked, or the vehicle is not the one
    /// its entry names. Nothing was sent in a raw session.
    Sanction,
    /// A step did not show what `docs/first-vehicle.md` says it must: the request after
    /// a listen was not answered as a proof of the framing, a raw read was not
    /// answered by the addressed unit in the framing's form.
    NotShown,
    /// A listen heard frames and they could not be written to the capture file, so
    /// they are lost.
    CaptureLost,
    /// The process was told to stop while it listened or was in a raw session. The
    /// command sent nothing more and left as it always does.
    Interrupted,
    /// The write gate refused: nothing that changes the vehicle was sent. Also a dry
    /// run whose plan cannot be executed.
    WriteRefused,
    /// The control unit answered a write with a negative response.
    WriteRejected,
    /// A write was confirmed by the control unit and the value read back is not the
    /// expected one.
    WriteMismatch,
    /// A write may have been sent and its outcome is not known from its answer, or
    /// `resolve` could not read the value back.
    WriteUnknown,
    /// The record of a write command could not be kept whole.
    WriteRecord,
    /// The record of the first vehicle procedure does not permit the command, or
    /// cannot be read: nothing was opened and nothing was sent.
    Procedure,
    /// The output could not be written.
    Output,
}

/// A command that did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: Kind,
    /// One or more lines for standard error, without the leading `error: `.
    pub message: String,
}

impl Failure {
    pub fn new(kind: Kind, message: impl Into<String>) -> Failure {
        Failure {
            kind,
            message: message.into(),
        }
    }

    pub fn usage(message: impl Into<String>) -> Failure {
        Failure::new(Kind::Usage, message)
    }

    pub fn input(message: impl Into<String>) -> Failure {
        Failure::new(Kind::Input, message)
    }

    /// The process exit code: 2 for arguments that do not make a command, a code of
    /// its own for each way a write command ends that is not a completed dry run or a
    /// verified write (10 refused, 11 rejected, 12 mismatch, 13 unknown, 14 a record
    /// that could not be kept), and 1 for everything else.
    pub fn exit_code(&self) -> u8 {
        match self.kind {
            Kind::Usage => 2,
            Kind::WriteRefused => 10,
            Kind::WriteRejected => 11,
            Kind::WriteMismatch => 12,
            Kind::WriteUnknown => 13,
            Kind::WriteRecord => 14,
            _ => 1,
        }
    }

    /// Whether the failure ended the command in a way that stops the procedure of
    /// `docs/first-vehicle.md` on a vehicle (its step 3, "What stops the procedure"):
    /// the port, an adapter restart, a CAN error, a timeout of the adapter, a framing
    /// that the proving read did not prove, any other error of the driver (a fault
    /// while listening and a raw session the driver refused among them), a step that
    /// did not show what it must (steps 4 and 5), and any failure of a command whose
    /// `01 00` was not answered with a proof of the framing (`proving_read_unproven`).
    ///
    /// Not among them, because the procedure calls them findings: a control unit that
    /// does not support a service or answers with an error, a request nobody answers
    /// once the framing is proven or that needs no proof, a report with failed reads
    /// in it, a file that was refused, a read the sanctions file does not allow, and
    /// output that could not be written.
    pub fn stops_the_procedure(&self, proving_read_unproven: bool) -> bool {
        match self.kind {
            Kind::Port
            | Kind::AdapterRestart
            | Kind::CanError
            | Kind::Timeout
            | Kind::FramingUnproven
            | Kind::Driver
            | Kind::NotShown
            | Kind::CaptureLost => true,
            Kind::Answer | Kind::NoAnswer | Kind::Partial => proving_read_unproven,
            Kind::Usage
            | Kind::Input
            | Kind::Sanction
            | Kind::Interrupted
            | Kind::Procedure
            | Kind::Output => false,
            // A write is not a step of that procedure: it comes after it. A refusal,
            // a rejection and a mismatch are answers.
            Kind::WriteRefused | Kind::WriteRejected | Kind::WriteMismatch => false,
            // What a control unit holds is not known, or the record of what was done
            // is not whole: nothing more is done to the vehicle until a person has
            // looked.
            Kind::WriteUnknown | Kind::WriteRecord => true,
        }
    }

    /// The `stop:` line of a failure that stops: the one that names the write for an
    /// unknown outcome and a record that could not be kept, the one of the procedure
    /// of `docs/first-vehicle.md` for every other.
    pub fn stop_line(&self) -> &'static str {
        match self.kind {
            Kind::WriteUnknown | Kind::WriteRecord => crate::WRITE_STOP,
            _ => crate::STOP,
        }
    }

    /// A failure of the driver. A restart, a CAN error and a timeout each have their own
    /// wording, because each calls for something different from the person at the keyboard.
    pub fn driver(error: &obdkit_stn::Error, privacy: &Privacy) -> Failure {
        match error {
            obdkit_stn::Error::AdapterReset => Failure::new(
                Kind::AdapterRestart,
                "the adapter restarted and lost its settings (its supply voltage dipped, or \
                 it was unplugged). Nothing more was sent. On a vehicle this stops the \
                 procedure of docs/first-vehicle.md: do not run the command again to see \
                 whether it works. With no vehicle connected the command can be run again.",
            ),
            obdkit_stn::Error::Fault {
                fault: Fault::CanError,
                command,
            } => Failure::new(
                Kind::CanError,
                format!(
                    "CAN error on `{command}`: the adapter could not use the bus. That is \
                     what it says with no bus connected or powered, and when --protocol \
                     names another bus or bit rate. On a vehicle this stops the \
                     procedure of docs/first-vehicle.md: do not try another protocol to \
                     see whether it works."
                ),
            ),
            obdkit_stn::Error::Timeout { command } => Failure::new(
                Kind::Timeout,
                format!(
                    "timeout: the adapter did not finish `{command}` in time. On a vehicle \
                     this stops the procedure of docs/first-vehicle.md: pull the adapter \
                     out of the diagnostic connector, and do not try again with other \
                     settings. With no vehicle connected, check --port and --baud, and \
                     unplug and replug the adapter if it stays silent."
                ),
            ),
            obdkit_stn::Error::FramingUnproven(why) => Failure::new(
                Kind::FramingUnproven,
                format!(
                    "the framing is not proven, so the request was not sent: {why}.\n\
                     Stop here and see docs/first-vehicle.md, step 2."
                ),
            ),
            // What the error quotes of the adapter is left out.
            other => Failure::new(Kind::Driver, privacy.driver_error(other)),
        }
    }

    /// A failure reported by the diagnostic services layer for a whole command.
    pub fn diag(error: &obdkit_diag::Error, privacy: &Privacy) -> Failure {
        match error {
            obdkit_diag::Error::Driver(error) => Failure::driver(error, privacy),
            obdkit_diag::Error::NoAnswer { .. } => Failure::no_answer(),
            other => Failure::new(Kind::Answer, privacy.diag_error(other)),
        }
    }

    pub fn no_answer() -> Failure {
        Failure::new(
            Kind::NoAnswer,
            "no control unit answered. Either none is awake on the bus, or --protocol \
             names a bus the control unit is not on.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restart_a_can_error_and_a_timeout_each_have_their_own_wording() {
        let privacy = Privacy::new(false);
        let restart = Failure::driver(&obdkit_stn::Error::AdapterReset, &privacy);
        let can = Failure::driver(
            &obdkit_stn::Error::Fault {
                command: "0100".into(),
                fault: Fault::CanError,
            },
            &privacy,
        );
        let timeout = Failure::driver(
            &obdkit_stn::Error::Timeout {
                command: "STP 33".into(),
            },
            &privacy,
        );
        assert_eq!(restart.kind, Kind::AdapterRestart);
        assert!(restart.message.contains("restarted") && restart.message.contains("again"));
        // No hint tells the reader to do what the procedure forbids on a vehicle.
        for failure in [&restart, &can, &timeout] {
            assert!(
                failure
                    .message
                    .contains("On a vehicle this stops the procedure of docs/first-vehicle.md"),
                "{}",
                failure.message
            );
        }
        assert!(restart.message.contains("do not run the command again"));
        assert!(!restart.message.contains(". Run the command again"));
        assert!(timeout
            .message
            .contains("do not try again with other settings"));
        assert!(timeout
            .message
            .contains("With no vehicle connected, check --port and --baud"));
        assert_eq!(can.kind, Kind::CanError);
        assert!(can.message.contains("CAN error") && can.message.contains("no bus connected"));
        assert_eq!(timeout.kind, Kind::Timeout);
        assert!(timeout.message.contains("timeout") && timeout.message.contains("STP 33"));
        for failure in [&restart, &can, &timeout] {
            assert_eq!(failure.exit_code(), 1);
        }
        assert_ne!(restart.message, can.message);
        assert_ne!(can.message, timeout.message);
    }

    #[test]
    fn no_hint_tells_the_person_to_connect_a_vehicle() {
        let privacy = Privacy::new(false);
        let can = Failure::driver(
            &obdkit_stn::Error::Fault {
                command: "STPX h:7DF, d:0100".into(),
                fault: Fault::CanError,
            },
            &privacy,
        );
        for message in [can.message, Failure::no_answer().message] {
            assert!(!message.contains("ignition"), "{message}");
            assert!(!message.contains("plugged into"), "{message}");
        }
        assert!(crate::args::USAGE.contains("Nothing here has run on a vehicle"));
        assert!(crate::args::USAGE.contains("docs/first-vehicle.md, step by step and in order"));
        assert!(!crate::args::USAGE.contains("send requests to a vehicle"));
    }

    #[test]
    fn other_driver_errors_keep_the_driver_wording_and_usage_exits_with_2() {
        let privacy = Privacy::new(false);
        let busy = Failure::driver(
            &obdkit_stn::Error::Fault {
                command: "0100".into(),
                fault: Fault::BusBusy,
            },
            &privacy,
        );
        assert_eq!(busy.kind, Kind::Driver);
        assert_eq!(busy.message, "`0100`: bus busy");
        assert_eq!(Failure::usage("x").exit_code(), 2);
        assert_eq!(Failure::input("x").exit_code(), 1);
    }

    #[test]
    fn a_bad_reply_to_the_serial_number_command_is_withheld() {
        let error = obdkit_stn::Error::UnexpectedReply {
            command: "STSN".into(),
            reply: "000000000000 extra".into(),
        };
        let masked = Failure::driver(&error, &Privacy::new(false));
        assert!(!masked.message.contains("000000"), "{}", masked.message);
        assert!(!masked.message.contains("extra"), "{}", masked.message);
        assert!(masked.message.contains("withheld"));
        let shown = Failure::driver(&error, &Privacy::new(true));
        assert!(shown.message.contains("000000000000 extra"));
    }

    #[test]
    fn frames_quoted_by_the_driver_are_withheld_unless_identifiers_are_shown() {
        let error = obdkit_stn::Error::Reassembly("`7E8 21 5A 5A 5A 46 41 4B 45`: bad".into());
        let privacy = Privacy::new(false);
        let masked = Failure::driver(&error, &privacy);
        assert_eq!(masked.kind, Kind::Driver);
        assert!(!masked.message.contains("5A 5A"), "{}", masked.message);
        assert!(privacy.masked_anything());
        let shown = Failure::driver(&error, &Privacy::new(true));
        assert!(shown.message.contains("5A 5A"));
    }

    #[test]
    fn a_diagnostic_failure_is_sorted_by_what_it_is() {
        let privacy = Privacy::new(false);
        let driver = obdkit_diag::Error::Driver(obdkit_stn::Error::AdapterReset);
        assert_eq!(Failure::diag(&driver, &privacy).kind, Kind::AdapterRestart);
        let silent = obdkit_diag::Error::NoAnswer { service: 0x22 };
        assert_eq!(Failure::diag(&silent, &privacy).kind, Kind::NoAnswer);
        let refused = obdkit_diag::Error::Negative {
            service: 0x22,
            code: obdkit_diag::NegativeResponseCode::RequestOutOfRange,
        };
        let failure = Failure::diag(&refused, &privacy);
        assert_eq!(failure.kind, Kind::Answer);
        assert!(failure.message.contains("request out of range"));
    }
}
