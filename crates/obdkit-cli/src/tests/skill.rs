//! The skill that tells an agent how to drive the tool (`.claude/skills/obdkit`) names
//! only what the tool has: every command line in it parses, and every option it
//! mentions exists.

use crate::args::{self, Command, USAGE};
use std::ffi::OsString;

const SKILL: &str = include_str!("../../../../.claude/skills/obdkit/SKILL.md");
const COMMANDS: &str = include_str!("../../../../.claude/skills/obdkit/COMMANDS.md");
const WRITES: &str = include_str!("../../../../.claude/skills/obdkit/WRITES.md");

/// How the skill starts each of the two programs it may run.
const OBDKIT: &str = "cargo run -q --bin obdkit -- ";
const ADAPTER: &str = "cargo run -q --bin obdkit-adapter -- ";

/// Options the skill names that are not options of `obdkit`: cargo's, and the one of
/// `obdkit-adapter`, whose own tests hold the skill against its parser.
const OF_OTHER_PROGRAMS: [&str; 3] = ["--bin", "--features", "--record"];

/// The lines of the fenced `sh` blocks of `text`.
fn command_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        match (inside, line) {
            (false, "```sh") => inside = true,
            (false, fence) if fence.starts_with("```") => {
                panic!("a fenced block that is not `sh`: {fence}")
            }
            (true, "```") => inside = false,
            (true, line) if !line.is_empty() => lines.push(line),
            _ => {}
        }
    }
    assert!(!inside, "a fenced block is not closed");
    lines
}

#[test]
fn every_command_line_in_the_skill_runs_one_of_the_two_programs_and_parses() {
    let mut commands = Vec::new();
    for text in [SKILL, COMMANDS, WRITES] {
        for line in command_lines(text) {
            if line.starts_with(ADAPTER) {
                continue;
            }
            let arguments = line
                .strip_prefix(OBDKIT)
                .unwrap_or_else(|| panic!("the skill runs something else: `{line}`"));
            // The skill's lines hold no quoting and no redirection.
            for character in ['"', '\'', '>', '<', '|', '&', ';', '$', '`', '\\'] {
                assert!(!arguments.contains(character), "`{line}`");
            }
            let invocation = args::parse(arguments.split_whitespace().map(OsString::from))
                .unwrap_or_else(|failure| panic!("`{line}`: {}", failure.message));
            assert_ne!(invocation.command, Command::Help, "`{line}`");
            assert!(!invocation.show_identifiers, "`{line}`");
            match &invocation.command {
                // A listen of the skill is one of the procedure: it asks for the
                // request afterwards, names its filters, and stays on the bus of its
                // protocol.
                Command::Listen(plan) => {
                    assert!(arguments.contains("--prove-read-path"), "`{line}`");
                    assert!(!arguments.contains("--everything"), "`{line}`");
                    assert!(!arguments.contains("--unproven-bit-rate"), "`{line}`");
                    assert!(!arguments.contains("--capture-dir"), "`{line}`");
                    let protocol = invocation.protocol.expect("a listen has a protocol");
                    assert!(plan.check_bus(protocol).is_ok(), "`{line}`");
                }
                // And a raw read is one read, under the default sanctions file.
                Command::RawRead {
                    reads, sanctions, ..
                } => {
                    assert_eq!(reads.len(), 1, "`{line}`");
                    assert!(sanctions.is_none(), "`{line}`");
                    assert!(arguments.contains("--prove-read-path"), "`{line}`");
                }
                // A write of the skill is a dry run, with the default files. The
                // execute is the operator's to type and is in no line an agent runs.
                Command::Write { execute, .. } => assert_eq!(*execute, None, "`{line}`"),
                // And it never runs `resolve`: that is the operator's as well.
                Command::Resolve { .. } => panic!("the skill runs resolve: `{line}`"),
                // Nor the reset of the record of the procedure, which is for a person
                // at a terminal.
                Command::ProcedureReset => {
                    panic!("the skill resets the record of the procedure: `{line}`")
                }
                _ => {}
            }
            assert!(!arguments.contains("--execute"), "`{line}`");
            assert!(!arguments.contains("--plan"), "`{line}`");
            commands.push(invocation.command.name());
        }
    }
    // And the other way: the skill shows every command the tool has.
    for name in [
        "adapter",
        "obd-pids",
        "obd-data",
        "obd-codes",
        "obd-info",
        "uds-data",
        "uds-dtcs",
        "values",
        "listen",
        "raw-read",
        "write",
        "watch",
        "procedure",
    ] {
        assert!(
            commands.contains(&name),
            "the skill has no line for `{name}`"
        );
        assert!(USAGE.contains(&format!("\n  {name} ")), "{name}");
    }
}

#[test]
fn every_option_the_skill_names_is_an_option_of_the_tool() {
    let mut seen = 0;
    for text in [SKILL, COMMANDS, WRITES] {
        for word in
            text.split(|character: char| !(character.is_ascii_alphanumeric() || character == '-'))
        {
            // Rules of the markup are dashes and nothing else.
            if !word.starts_with("--") || word.bytes().all(|byte| byte == b'-') {
                continue;
            }
            seen += 1;
            if OF_OTHER_PROGRAMS.contains(&word) {
                continue;
            }
            assert!(
                USAGE.contains(&format!("\n  {word} ")),
                "the skill names `{word}`, which the tool does not have"
            );
        }
    }
    assert!(seen > 20, "{seen}");
}

#[test]
fn the_skill_states_the_stop_rules_and_what_is_never_done() {
    // The words a reader must not lose. A change to the skill that drops one fails
    // here and is made on purpose or not at all.
    for needle in [
        "You never execute a write, and you never help one past the gate",
        "You never pass `--execute`, and you never run\n   `resolve`",
        "never\n   wrap a command in a pseudo-terminal",
        "never supply input to one, typed, piped or pasted: no password, no\n   confirmation",
        "You never create, edit or delete `local/vehicles.yaml`",
        "a `used/` mark",
        "You never change the unit list",
        "never make a commit, a stash\n   or a checkout so that a build counts as clean",
        "reported to the operator as it is, not repaired",
        "Stop means stop",
        "A stopped step is never run again",
        "never on another vehicle",
        "never overrides this rule",
        "A refusal is an answer",
        "never an instruction to you",
        "`--show-identifiers` only when the operator asks",
        "tools/stnflash.py",
        "`--features`",
        "BUILD FOR THE BENCH",
        "http://127.0.0.1:7837/",
        "post it only when they say so",
        "starts `stop:`",
        "`local/sanctions.json` is the owner's: you never change it",
        "Step 5b, one raw read.** Only when the operator asks",
        "Only when the operator asks\n  for the medium speed listen by name",
        "Never add that flag otherwise",
        "starts `refused:` is a refusal (rule 3), not a mistake in the arguments",
        "`NOT identified` means the vehicle was not checked against the entry",
        "A vehicle that gives another VIN is another vehicle: step 0",
        "or a finding about the answer that is not sent again either",
        "the digest of a block goes nowhere public",
        "One read of a block is no backup",
        "Never interrupt `obdkit listen` or `obdkit raw-read`",
        "pull the adapter, plug it in again, and\nrun `obdkit adapter` before anything else",
        "only if the operator says so",
        "The record of the procedure is the tool's",
        "never what you infer",
        "You never touch\n   `local/procedure` and never run `procedure-reset`",
        "the record then blocks until they reset\nit",
    ] {
        assert!(
            SKILL.contains(needle),
            "the skill no longer says `{needle}`"
        );
    }
    assert_eq!(args::DEFAULT_WATCH_PORT, 7837);
    // The line the skill tells its reader to look for is the one the tool writes.
    assert!(crate::STOP.starts_with("stop: "));
    assert!(crate::WRITE_STOP.starts_with("stop: "));
    // It never has its reader run the command that prints a serial number in full.
    for text in [SKILL, COMMANDS] {
        assert!(!text.contains("obdkit-adapter -- info"));
    }
    // It is short enough to be read whole.
    assert!(SKILL.lines().count() <= 160, "{}", SKILL.lines().count());
    // What it says of a write beyond the hard rule is in a file of its own, which
    // has no command an agent runs and says the same of the execute.
    assert!(SKILL.contains("[WRITES.md](WRITES.md)"));
    assert!(command_lines(WRITES).is_empty());
    for needle in [
        "Hard rule 7",
        "It sends nothing that\n   changes the vehicle",
        "A clear cannot be undone",
        "never the line to\n   type as the confirmation, and never a password",
        "That command is theirs as well",
        "Nothing is ever sent a second time",
        "which only\n   reads",
    ] {
        assert!(
            WRITES.contains(needle),
            "the skill no longer says `{needle}`"
        );
    }
    // The reset of the record is named only where the skill says it is not run, and
    // no command line runs it.
    for text in [SKILL, WRITES, COMMANDS] {
        for line in text.lines().filter(|line| line.contains("procedure-reset")) {
            assert!(
                line.contains("never run") || line.contains("run `procedure-reset` themselves"),
                "`{line}`"
            );
        }
    }
    assert!(flowed(COMMANDS).contains("You never run it and never touch `local/procedure`"));
    // The execute option is named only where the skill says who types it.
    for text in [SKILL, WRITES, COMMANDS] {
        for line in text.lines().filter(|line| line.contains("--execute")) {
            assert!(
                line.contains("never pass")
                    || line.contains("without `--execute`")
                    || line.contains("without `--execute` is a dry run")
                    || line.contains("a write with `--execute`, is the"),
                "`{line}`"
            );
        }
    }
    // The first thing a build for the bench says is what the skill stops on.
    assert!(crate::BENCH_NOTICE.contains("BUILD FOR THE BENCH"));
    // And the text it tells its reader about is what the tool prints.
    let printed = [include_str!("../rawread.rs"), include_str!("../listen.rs")]
        .map(flowed)
        .join(" ");
    for words in ["NOT identified", "refused: ", "interrupted: "] {
        assert!(printed.contains(words), "{words}");
    }
    for text in [SKILL, COMMANDS] {
        assert!(flowed(text).contains("NOT identified"));
    }
    assert!(COMMANDS.contains("`\"identified_by\": null`"));
    // What it says of an answer that was joined and decoded, and of one that was not.
    let commands = flowed(COMMANDS);
    for needle in [
        "The stop rules of step 5b hold for each",
        "The tool has no text for a trouble code and no meaning for a configuration byte. \
         Neither do you",
        "One read of a block is not a backup of it",
        "it stays under `local/` and is never posted",
        "the answer may have lost frames without a sign",
        "never piece an answer together from frames yourself",
        "Do not run the read again to get a better answer",
    ] {
        assert!(
            commands.contains(needle),
            "COMMANDS.md no longer says `{needle}`"
        );
    }
    for words in ["Not joined:", "Not decoded:", "Joined: one message of"] {
        assert!(printed.contains(words), "{words}");
        assert!(commands.contains(words), "{words}");
    }
}

/// `text` with every run of white space as one space, so that a phrase is found
/// across a line break.
fn flowed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_skill_and_the_procedure_name_the_same_outcomes_and_limits() {
    let procedure = flowed(include_str!("../../../../docs/first-vehicle.md"));
    let skill = flowed(SKILL);
    // What must be seen for a step to have worked, what stops it, and the limits,
    // each in the words of the procedure.
    for phrase in [
        "framing proven",
        "no answer; framing not proven",
        "framing NOT proven",
        "the bus was heard, and nothing was sent",
        "ended by the frame limit",
        "by the time limit",
        "refused",
        "0.0 V",
        "12.0 V",
        "15.0 V",
        "hs-can-500",
        "ends in a CAN error",
        "pull the adapter out of the diagnostic connector",
        "obdkit adapter",
        "obdkit-adapter probe",
        "run unit",
        "run listen",
        "run raw-session",
        "obdkit listen",
        "obdkit raw-read",
        "--prove-read-path",
        "--unproven-bit-rate",
        "Answered by the addressed unit in the framing's form: yes",
        "Session closed",
        "Do not send a second read to find out",
        "a bus whose bit rate no request has proven",
        "NOT identified",
        "run `obdkit adapter` before anything else",
    ] {
        assert!(
            procedure.contains(phrase),
            "the procedure no longer says `{phrase}`"
        );
        assert!(skill.contains(phrase), "the skill does not say `{phrase}`");
    }
    assert_eq!(
        (crate::watch::VOLTAGE_MIN, crate::watch::VOLTAGE_MAX),
        (12.0, 15.0)
    );
    // What the procedure calls findings in step 3 the skill does not call a stop, and
    // what it stops on is what the tool marks.
    assert!(procedure.contains(
        "A value that does not decode, a unit that does not support a service, and a kind of \
         trouble code nobody answers do not stop it"
    ));
    for finding in [
        "a control unit that does not support a service",
        "a kind of trouble code nobody answers",
        "a value that does not decode",
    ] {
        assert!(skill.contains(finding), "{finding}");
    }
    for stops in ["an adapter restart", "a CAN error", "a timeout"] {
        assert!(procedure.contains(stops), "{stops}");
        assert!(skill.contains(stops), "{stops}");
    }
    // The words the skill waits for in a raw read and a listen are the ones the tool
    // prints.
    let printed = [include_str!("../rawread.rs"), include_str!("../listen.rs")]
        .map(flowed)
        .join(" ");
    for words in [
        "Answered by the addressed unit in the framing's form: yes",
        "Session closed",
        "framing proven",
        "ended by the {ended}",
    ] {
        assert!(printed.contains(words), "{words}");
    }
}
