# A write with obdkit: the dry run is yours, the execute is the operator's

Hard rule 7 of [SKILL.md](SKILL.md) holds for everything here.

A write comes after the whole procedure of `docs/first-vehicle.md` on that vehicle, never during it, and
only when the operator asks for it by name. `docs/write-gate.md` is the design.

1. Run the dry run from COMMANDS.md, with the request and response identifiers of the
   one control unit the operator names. It listens for a second tester, identifies
   the vehicle and the unit, reads and saves what the operation would erase, and
   checks voltage, session, speed and the computer's power. It sends nothing that
   changes the vehicle.
2. Show the operator the report whole: the vehicle (by the end of its number), the
   unit, the bytes that would be sent, what was read, what it costs, the notes, and
   the plan digest. A clear cannot be undone. Say so.
3. Exit 10 is a refusal: nothing was sent that changes the vehicle. Report the reason
   (rule 3). A unit type that is not on the operation's list cannot be written to
   until a reviewed change lists it: the record of that dry run is the evidence such
   a change cites.
4. If the operator decides to go ahead, give them the one command line the report
   printed under "To execute it", unchanged, and nothing else: never the line to
   type as the confirmation, and never a password. They type it in their own
   terminal, where the operating system asks them to authenticate and the tool then
   asks for the confirmation. You wait, and then read the outcome on the operator
   page or from what they tell you.
5. Outcomes: exit 0 is verified. Exit 11 (rejected), 12 (mismatch) and 13 (unknown)
   each say what the control unit holds, and 14 says that the record of the attempt
   could not be kept. Nothing is ever sent a second time, by the tool or by you.
   After exit 13 with a write that could not be verified, every further write to
   that vehicle is refused until the operator has run `obdkit resolve`, which only
   reads, on the record the report names. That command is theirs as well: give it
   to them as the report printed it.
