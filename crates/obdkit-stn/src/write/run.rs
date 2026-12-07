//! The three things a caller does with the gate, each as one call: a dry run, an
//! execute by digest, and resolving a write whose outcome was not recorded.
//!
//! Each is the fixed order of the steps in `gate.rs` and `execute.rs`. A caller that
//! uses these has no order of its own to get wrong.

use super::{
    Connected, Digest, Host, Operation, Operator, Outcome, Records, Refusal, Report, Resolution,
    Tool, UnitTarget, Value,
};
use crate::adapter::Adapter;

/// What the gate cannot know itself: the tool it runs in, the record store, the
/// person and the computer.
pub struct Surroundings<'a> {
    pub tool: &'a Tool,
    pub records: &'a mut dyn Records,
    pub operator: &'a mut dyn Operator,
    pub host: &'a mut dyn Host,
}

/// How a dry run ended.
#[derive(Debug, Clone, PartialEq)]
pub enum DryRun {
    /// A check failed before there was a plan. Nothing state-changing was sent, as in
    /// every dry run.
    Refused(Refusal),
    /// Every read and check that needs no state change was made, and the record is
    /// kept. `executable` says whether an execute with the digest of the report is
    /// possible at all: not for a unit type that is not on the operation's list, and
    /// not from a tool that was not built from a commit.
    Planned {
        report: Box<Report>,
        executable: Result<(), Refusal>,
    },
}

/// A dry run of `operation` on `unit`: identify, plan, keep the record. It sends
/// read-only requests and nothing else, and it asks nothing of the person.
pub fn dry_run(
    adapter: &mut Adapter,
    unit: UnitTarget,
    operation: &'static Operation,
    surroundings: &mut Surroundings<'_>,
) -> DryRun {
    let planned = Connected::identify(adapter, unit, surroundings.records).and_then(|mut unit| {
        let plan = unit.plan(
            operation,
            Value::None,
            surroundings.tool,
            surroundings.host,
            surroundings.records,
        )?;
        plan.save(surroundings.records)?;
        Ok(plan)
    });
    match planned {
        Err(refusal) => DryRun::Refused(refusal),
        Ok(plan) => DryRun::Planned {
            executable: plan.executable(),
            report: Box::new(plan.report().clone()),
        },
    }
}

/// An execute of `operation` on `unit` with the digest a dry run showed: identify,
/// plan from fresh reads, confirm against `previewed`, execute. Every path returns an
/// outcome, and the request is sent at most once.
pub fn execute(
    adapter: &mut Adapter,
    unit: UnitTarget,
    operation: &'static Operation,
    previewed: &Digest,
    surroundings: &mut Surroundings<'_>,
) -> Outcome {
    let mut unit = match Connected::identify(adapter, unit, surroundings.records) {
        Ok(unit) => unit,
        Err(refusal) => return Outcome::Refused(refusal),
    };
    let plan = unit.plan(
        operation,
        Value::None,
        surroundings.tool,
        surroundings.host,
        surroundings.records,
    );
    let confirmed =
        plan.and_then(|plan| plan.confirm(previewed, surroundings.records, surroundings.operator));
    match confirmed {
        Ok(confirmed) => unit.execute(confirmed, surroundings.records, surroundings.host),
        Err(refusal) => Outcome::Refused(refusal),
    }
}

/// For a write to `unit` whose outcome was not recorded: identifies the vehicle and
/// the unit, reads the value back and holds it against `saved`, the value saved
/// before that write. Read-only requests and nothing else. `expected_vin` is the
/// vehicle of the record: another vehicle is refused.
pub fn resolve(
    adapter: &mut Adapter,
    unit: UnitTarget,
    expected_vin: &str,
    saved: &[u8],
    records: &mut dyn Records,
) -> Result<Resolution, Refusal> {
    let unit = Connected::identify(adapter, unit, records)?;
    if unit.vehicle().vin() != expected_vin {
        return Err(super::gate::refused(
            records,
            Refusal::new(
                super::Rule::Vehicle,
                "the vehicle that is connected is not the vehicle of the record",
            ),
        ));
    }
    Ok(unit.resolve(saved, records))
}
