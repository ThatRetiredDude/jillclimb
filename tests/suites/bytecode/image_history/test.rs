//! Replay the first and last standalone Program writers of each released
//! schema. The outer envelope is a test format, independent of realm framing.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::io;

use jillclimb_bytecode::{BYTECODE_VERSION, BytecodeError, CodeRecord, CodeStep, CodeUpgrade};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, Budget, Capability, Checkpoint, CompileOptions, ErrorKind, ExecutionError, Fault, Goal,
    Limit, Policy, Program, Realm, Resource, SnapshotError, SnapshotReader, SnapshotWriter, Value,
    compile,
};
use jillclimb_snapshot::{Decoder, Encoder};
use jillclimb_snapshot_examples::{Encoding, Input, Output};

const ENVELOPE: u32 = 0x494d_4701;
const ORIGINAL: Corpus = Corpus {
    cases: include_str!("cases.tsv"),
    writers: include_str!("writers.tsv"),
    receipts: include_str!("receipts.tsv"),
    bytes: include_bytes!("images.bin"),
    count: 507,
    through: 13,
};
const READS: Corpus = Corpus {
    cases: include_str!("reads/cases.tsv"),
    writers: include_str!("reads/writers.tsv"),
    receipts: include_str!("reads/receipts.tsv"),
    bytes: include_bytes!("reads/images.bin"),
    count: 164,
    through: 13,
};
const PARAMETERS: Corpus = Corpus {
    cases: include_str!("parameters/cases.tsv"),
    writers: include_str!("parameters/writers.tsv"),
    receipts: include_str!("parameters/receipts.tsv"),
    bytes: include_bytes!("parameters/images.bin"),
    count: 193,
    through: 7,
};

struct Corpus {
    cases: &'static str,
    writers: &'static str,
    receipts: &'static str,
    bytes: &'static [u8],
    count: usize,
    through: u32,
}

struct Probe {
    name: &'static str,
    options: CompileOptions,
    source: &'static str,
    after: Option<Program<Vec<u8>>>,
}

impl Probe {
    fn new(line: &'static str) -> Self {
        let mut fields = line.split('\t');
        let name = fields.next().unwrap();
        let (goal, strict) = match fields.next().unwrap() {
            "module" => (Goal::Module, false),
            "script" => (Goal::Script, false),
            "strict" => (Goal::Script, true),
            mode => panic!("unknown mode {mode}"),
        };
        let source = fields.next().unwrap();
        let policy = Policy::default();
        let after = fields
            .next()
            .map(|text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap());
        assert!(fields.next().is_none());
        Self {
            name,
            options: CompileOptions { goal, strict },
            source,
            after,
        }
    }

    fn execute(&self, program: &Program<Vec<u8>>) {
        let policy = Policy::default();
        let realm = Realm::new(&Local, &policy);
        assert_eq!(program.options(), self.options);
        assert_eq!(program.source(), Some(self.source));
        let result = run(realm.execute(program));
        if self.name == "import" {
            assert!(matches!(
                result,
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
            return;
        }
        let expected = if self.options.goal == Goal::Module {
            Value::Undefined
        } else {
            Value::Boolean(true)
        };
        assert_eq!(result.unwrap(), expected, "{}", self.name);
        if matches!(self.name, "async" | "promise") {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        if let Some(continuation) = &self.after {
            assert_eq!(
                run(realm.execute(continuation)).unwrap(),
                Value::Boolean(true)
            );
        }
        if self.name == "closure" {
            restricted_global(program);
        }
    }

    fn execute_fresh(&self) {
        let program = run(compile(
            &Local,
            self.source,
            self.options,
            &Policy::default(),
        ))
        .unwrap();
        self.execute(&program);
    }
}

struct Image {
    name: &'static str,
    ordinal: usize,
    version: u32,
    logical: usize,
    code: usize,
    work: usize,
    fuel: usize,
    fixed: &'static [u8],
    varint: &'static [u8],
}

impl Image {
    fn ambiguous(&self) -> bool {
        self.ordinal == 313 && matches!(self.name, "closure" | "top")
    }

    fn checkpoint(&self) -> Checkpoint {
        let mut budget = Budget::new(&saved_policy());
        budget.charge(&Local, Resource::Fuel, self.fuel).unwrap();
        budget
            .charge(&Local, Resource::MemoryBytes, self.code)
            .unwrap();
        Checkpoint::from_trusted_parts(&Local, &budget, self.logical).unwrap()
    }

    fn fields(&self) -> Vec<Atom> {
        let fields = atoms(Input::new(Encoding::Fixed, self.fixed));
        assert_eq!(fields, atoms(Input::new(Encoding::Varint, self.varint)));
        assert_eq!(fields[0], Atom::U32(ENVELOPE));
        assert_eq!(fields[1], Atom::U32(self.version));
        assert_eq!(fields[11], Atom::U64(u64::try_from(self.work).unwrap()));
        assert_eq!(self.fuel, self.code);
        assert_eq!(self.logical, self.code + 50);
        assert_eq!(fields.len(), self.code + 12);
        fields
    }

    // Recover the strict parameters on 6→7. On 13→15, catch scopes are
    // distinct and a hoisted function is bound using its store's name ID.
    fn expected_body(&self, parameters: &[usize]) -> Vec<Atom> {
        let mut fields = self.fields();
        if self.version < 7 {
            strict_stores(&mut fields, parameters);
        }
        let code = instructions(&mut fields);
        let mut replace = |pc: usize, byte: usize, from, to| {
            let field = &mut code[pc][byte];
            assert_eq!(*field, Atom::U8(from));
            *field = Atom::U8(to);
        };
        if matches!(self.name, "handler" | "tdz") {
            replace(8, 0, 13, 87);
        }
        if self.name == "annex" {
            replace(16, 0, 13, 87);
        }
        if self.name == "catch" {
            replace(19, 0, 13, 87);
        }
        let (store, name) = match self.name {
            "closure" => (4, 3),
            "async" | "annex" => (3, 2),
            "generator" | "spread" | "top" => (2, 1),
            _ => return fields,
        };
        replace(0, 2, 0, name);
        replace(store, 0, 11, 88);
        replace(store, 1, u8::from(matches!(self.name, "spread" | "top")), 0);
        fields
    }

    fn check(&self, probe: &Probe, parameters: &[usize]) {
        let checkpoint = self.checkpoint();
        let mut expected = self.expected_body(parameters);
        expected[1] = Atom::U32(BYTECODE_VERSION);
        for (mut input, next) in [
            (Input::new(Encoding::Fixed, self.fixed), Encoding::Varint),
            (Input::new(Encoding::Varint, self.varint), Encoding::Fixed),
        ] {
            let mut output = Output::new(next);
            let (mut reader, mut budget) = Decoder::new(
                &Local,
                &mut input,
                &checkpoint,
                &Policy::permissive(),
                ENVELOPE,
            )
            .unwrap();
            assert_eq!(budget.policy(), checkpoint.budget().policy());
            let (program, guard) = run(Program::read_snapshot(&Local, &mut budget, &mut reader))
                .unwrap_or_else(|error| panic!("v{} {}: {error}", self.version, self.name));
            reader.finish().unwrap();
            assert_eq!(program.byte_len(), self.code);
            assert_eq!(guard.used(Resource::Fuel), self.fuel);
            assert_eq!(guard.used(Resource::MemoryBytes), self.code);
            probe.execute(&program);

            let mut writer = Encoder::new(&Local, &mut output, &guard, ENVELOPE).unwrap();
            program.write_snapshot(&mut writer).unwrap();
            let saved = writer.finish().unwrap();
            expected[11] = Atom::U64(u64::try_from(program.verify_work()).unwrap());
            assert_eq!(
                atoms(output.input()),
                expected,
                "{} at writer {}",
                self.name,
                self.ordinal
            );
            drop(program);
            drop(guard);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            let mut reload = output.input();
            let (mut reader, mut budget) =
                Decoder::new(&Local, &mut reload, &saved, &Policy::default(), ENVELOPE).unwrap();
            let (again, guard) =
                run(Program::read_snapshot(&Local, &mut budget, &mut reader)).unwrap();
            reader.finish().unwrap();
            assert_eq!(guard.used(Resource::Fuel), self.fuel);
            probe.execute(&again);
            drop(again);
            drop(guard);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }

    /// Restore under a stricter ceiling, retire the temporary program and
    /// check accounting even when its records or cost claim were rejected.
    fn verify(
        &self,
        mut input: Input<'_>,
        ceiling: &Policy,
    ) -> Result<usize, SnapshotError<TryReserveError, io::Error>> {
        let checkpoint = self.checkpoint();
        let (mut reader, mut budget) =
            Decoder::new(&Local, &mut input, &checkpoint, ceiling, ENVELOPE)?;
        let work = run(Program::read_snapshot(&Local, &mut budget, &mut reader))
            .map(|(program, _reservation)| program.verify_work());
        assert_eq!(budget.used(Resource::Fuel), self.fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        let work = work?;
        reader.finish()?;
        Ok(work)
    }

    fn check_incompatible(&self) {
        let expected = CodeStep::References.incompatible(CodeRecord::Instruction);
        for policy in [Policy::default(), Policy::permissive()] {
            for input in [
                Input::new(Encoding::Fixed, self.fixed),
                Input::new(Encoding::Varint, self.varint),
            ] {
                let error = self.verify(input, &policy).unwrap_err();
                assert!(matches!(error, SnapshotError::CodeMigration(e) if e == expected));
                assert_eq!(
                    std::error::Error::source(&error).unwrap().downcast_ref(),
                    Some(&expected)
                );
            }
        }
    }
}

// CanDeclareGlobalFunction rejects this property even though a variable
// assignment to it could succeed. Verify declaration failure before any write.
fn restricted_global(program: &Program<Vec<u8>>) {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let compile_script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = compile_script(
        "Object.defineProperty(globalThis,'make',{value:7,writable:true}); make===7",
    );
    let check = compile_script("make===7");
    assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
    let Err(ExecutionError::Exception(error)) = run(realm.execute(program)) else {
        panic!("function declaration must reject the nonenumerable and nonconfigurable property")
    };
    assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Type));
    assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
}

// Trusted limits of the historical duplication budget. These were identical
// across all writers. The receipt carries only live code bytes and spent fuel.
fn saved_policy() -> Policy {
    let mut policy = Policy::default();
    for (resource, limit) in [
        (Resource::SourceBytes, 1_048_576),
        (Resource::ParseWork, 8_388_608),
        (Resource::CompileWork, 8_388_608),
        (Resource::BytecodeBytes, 16_777_216),
        (Resource::ImportBytes, 16_777_216),
        (Resource::VerifyWork, 16_777_216),
        (Resource::Fuel, 10_000_000),
        (Resource::MemoryBytes, 67_108_864),
        (Resource::Frames, 1024),
        (Resource::Modules, 1024),
        (Resource::Jobs, 4096),
        (Resource::HostOperations, 64),
        (Resource::SnapshotBytes, 67_108_864),
        (Resource::SnapshotWork, 16_777_216),
    ] {
        policy.set(resource, Limit::Finite(limit));
    }
    policy
}

fn atoms(mut input: Input<'_>) -> Vec<Atom> {
    let mut atoms = Vec::new();
    while let Some(atom) = input.read().unwrap() {
        atoms.push(atom);
    }
    atoms
}

fn images(corpus: Corpus) -> Vec<Image> {
    let mut receipts = corpus.receipts.lines();
    let mut images = Vec::new();
    let mut offset = 0;
    let mut versions = Vec::new();
    for writer in corpus.writers.lines().skip(1) {
        let columns: Vec<_> = writer.split('\t').collect();
        let [
            commit,
            ordinal,
            version,
            _realm,
            count,
            start,
            len,
            bytes_hash,
            results_hash,
            _change,
        ] = columns.as_slice()
        else {
            panic!("invalid writer")
        };
        assert_eq!(commit.len(), 40);
        assert_eq!(bytes_hash.len(), 64);
        assert_eq!(results_hash.len(), 64);
        let version: u32 = version.parse().unwrap();
        if versions.last() != Some(&version) {
            versions.push(version);
        }
        assert_eq!(start.parse::<usize>().unwrap(), offset);
        let end = offset + len.parse::<usize>().unwrap();
        let initial = images.len();
        for case in corpus.cases.lines() {
            let columns: Vec<_> = receipts.next().unwrap().split('\t').collect();
            assert_eq!(columns[0], case.split_once('\t').unwrap().0);
            match columns.as_slice() {
                [_, "lower Unsupported" | "parse Syntax(32)"] => {}
                [name, "ok", logical, code, work, fuel, fixed, varint] => {
                    let boundary = offset + fixed.parse::<usize>().unwrap();
                    let next = boundary + varint.parse::<usize>().unwrap();
                    images.push(Image {
                        name,
                        ordinal: ordinal.parse().unwrap(),
                        version,
                        logical: logical.parse().unwrap(),
                        code: code.parse().unwrap(),
                        work: work.parse().unwrap(),
                        fuel: fuel.parse().unwrap(),
                        fixed: &corpus.bytes[offset..boundary],
                        varint: &corpus.bytes[boundary..next],
                    });
                    offset = next;
                }
                _ => panic!("unrecognized receipt {columns:?}"),
            }
        }
        assert_eq!(offset, end);
        assert_eq!(images.len() - initial, count.parse::<usize>().unwrap());
    }
    assert!(receipts.next().is_none());
    assert_eq!(offset, corpus.bytes.len());
    let mut path = vec![2];
    for step in CodeUpgrade::image(2).unwrap().steps() {
        assert_eq!(Some(&step.from()), path.last());
        path.push(step.to());
    }
    // Each corpus contains an uninterrupted prefix of the same path.
    // Exercise the current writer by fresh compilation and both exports.
    assert_eq!(versions.last(), Some(&corpus.through));
    for step in CodeUpgrade::image(corpus.through).unwrap().steps() {
        versions.push(step.to());
    }
    assert_eq!(path.last(), Some(&BYTECODE_VERSION));
    assert_eq!(
        CodeUpgrade::image(13).unwrap().steps(),
        [CodeStep::ScriptScopes]
    );
    assert_eq!(versions, path);
    assert_eq!(images.len(), corpus.count);
    images
}

/// Replays and re-exports every supported image in both encodings. A migrated
/// program must agree with fresh execution, including module effects and jobs.
#[test]
fn replay() {
    let images = images(ORIGINAL);
    let mut replayed = 0;
    for line in ORIGINAL.cases.lines() {
        let probe = Probe::new(line);
        probe.execute_fresh();
        for image in &images {
            if image.name == probe.name && !image.ambiguous() {
                image.check(&probe, &[]);
                replayed += 1;
            }
        }
    }
    assert_eq!(replayed, 506);
}

/// The first writer erased the distinction between a function declaration
/// and a variable initializer. Reject the affected records before publication.
#[test]
fn ambiguous_global_declaration_is_incompatible() {
    let images = images(ORIGINAL);
    let mut ambiguous = images.iter().filter(|image| image.ambiguous());
    let image = ambiguous.next().unwrap();
    assert!(ambiguous.next().is_none());
    assert_eq!(image.fields()[1], Atom::U32(2));
    image.check_incompatible();
}

/// Two different scripts from writer 313 have identical headers and every
/// non-source byte in common. Their modern global binding effects differ.
#[test]
fn declaration_and_initializer_lost_their_distinction() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        "Object.defineProperty(globalThis,'f',{value:7,writable:true}); f===7",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let mut original = include_bytes!("ambiguity.bin").as_slice();
    let mut records = Vec::new();
    for line in include_str!("ambiguity.tsv").lines() {
        let probe = Probe::new(line);
        // The two checked receipts from 80059c62 have identical sizes.
        let (fixed, rest) = original.split_at(726);
        let (varint, rest) = rest.split_at(694);
        original = rest;
        let image = Image {
            name: probe.name,
            ordinal: 313,
            version: 2,
            logical: 382,
            code: 332,
            work: 28,
            fuel: 332,
            fixed,
            varint,
        };
        let mut fields = image.fields();
        let source = fields.drain(12..12 + probe.source.len());
        assert!(source.eq(probe.source.bytes().map(Atom::U8)));
        records.push(fields);
        image.check_incompatible();

        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
        let modern = run(compile(&Local, probe.source, probe.options, &policy)).unwrap();
        match (probe.name, run(realm.execute(&modern))) {
            ("declare", Err(ExecutionError::Exception(value))) => {
                assert_eq!(realm.error_kind(value).unwrap(), Some(ErrorKind::Type));
            }
            ("anonymous", Ok(Value::Boolean(true))) => {}
            unexpected => panic!("{unexpected:?}"),
        }
    }
    assert!(original.is_empty());
    let [declaration, assignment] = records.as_slice() else {
        panic!("missing pair")
    };
    assert_eq!(declaration, assignment);
}

/// Compare the last and first authentic writers across each adjacent
/// upgrade. Reject a missing intervening origin even for a single feature.
#[test]
fn adjacent_writers() {
    let images = images(ORIGINAL);
    let mut compared = 0;
    for line in ORIGINAL.cases.lines() {
        compared += transitions(
            line.split_once('\t').unwrap().0,
            &images,
            &[],
            ORIGINAL.through,
        );
    }
    assert_eq!(compared, 262);
}

fn transitions(name: &str, images: &[Image], parameters: &[usize], through: u32) -> usize {
    let mut transitions = 0;
    let mut matches = images.iter().filter(|image| image.name == name);
    let mut before = matches.next().unwrap();
    let mut steps = CodeUpgrade::image(before.version).unwrap().steps().iter();
    for after in matches {
        if after.version != before.version {
            let step = steps.next().unwrap();
            assert_eq!((step.from(), step.to()), (before.version, after.version));
            let mut expected = atoms(Input::new(Encoding::Fixed, before.fixed));
            let actual = atoms(Input::new(Encoding::Fixed, after.fixed));
            if *step == CodeStep::StrictAssignments {
                strict_stores(&mut expected, parameters);
            }
            expected[1] = Atom::U32(step.to());
            expected[11] = Atom::U64(u64::try_from(after.work).unwrap());
            assert_eq!(expected, actual);
            transitions += 1;
        }
        before = after;
    }
    assert_eq!(before.version, through);
    assert_eq!(
        steps.as_slice(),
        CodeUpgrade::image(through).unwrap().steps()
    );
    transitions
}

/// Name reads in scripts, modules and strict function bodies retain their
/// semantics. Every writer refused both live and dead `with` statements.
#[test]
fn name_reads() {
    let images = images(READS);
    let mut compared = 0;
    let mut names = [0; 3];
    for line in READS.cases.lines() {
        let probe = Probe::new(line);
        let count = match probe.name {
            "with-live" | "with-unreached" => {
                assert!(!images.iter().any(|image| image.name == probe.name));
                continue;
            }
            "field" => 17,
            _ => 21,
        };
        compared += transitions(probe.name, &images, &[], READS.through);
        probe.execute_fresh();
        let mut checked = 0;
        for image in images.iter().filter(|image| image.name == probe.name) {
            for word in instructions(&mut image.fields()) {
                let Atom::U8(op) = word[0] else { panic!() };
                assert_ne!(op, 61);
                if let Some(i) = [10, 12, 57].iter().position(|&name| op == name) {
                    assert_eq!(word[1], Atom::U8(0));
                    names[i] += 1;
                }
            }
            image.check(&probe, &[]);
            checked += 1;
        }
        assert_eq!(checked, count, "{}", probe.name);
    }
    assert_eq!(compared, 86);
    assert_eq!(names, [206, 248, 63]);
}

/// An unchanged record can cost more under a newer verifier. Meter every
/// step and the current pass. Reject even the correct cost of another schema.
#[test]
fn historical_cost_is_checked_and_current_work_is_charged() {
    let images = images(ORIGINAL);
    for (name, origin, old, new) in [
        ("handler", 3, 44, 82),
        ("enumerate_let", 3, 58, 118),
        ("regexp", 10, 26, 66),
    ] {
        let image = images
            .iter()
            .rev()
            .find(|i| i.name == name && i.version == origin)
            .unwrap();
        let fields = atoms(Input::new(Encoding::Fixed, image.fixed));
        let Atom::U64(source) = fields[4] else {
            panic!()
        };
        let source = usize::try_from(source).unwrap();
        // Header, constants, instructions, functions and module entries.
        let mut records = 1;
        for slot in [6, 7, 9, 10] {
            let Atom::U32(count) = fields[slot] else {
                panic!()
            };
            records += usize::try_from(count).unwrap();
        }
        let path = CodeUpgrade::image(origin).unwrap();
        let travel = path.steps().len() * records;
        let next = images
            .iter()
            .find(|i| i.name == name && i.version == path.steps()[0].to())
            .unwrap();
        assert_eq!((image.work, next.work), (old, new));
        let Atom::U32(instructions) = fields[7] else {
            panic!()
        };
        // These three programs contain no hoists. Charge the bounded
        // ScriptScopes scans as well as each record edge and verification.
        let verification = travel + 6 * usize::try_from(instructions).unwrap() + new;
        for (resource, required) in [
            (Resource::VerifyWork, verification),
            (Resource::SnapshotWork, fields.len() + source + verification),
            (Resource::SnapshotBytes, image.logical),
            (Resource::ImportBytes, image.code),
            (Resource::Fuel, image.fuel),
        ] {
            for available in [0, required - 1, required, required + 1] {
                let mut policy = Policy::permissive();
                policy.set(resource, Limit::Finite(available));
                let result = image.verify(Input::new(Encoding::Varint, image.varint), &policy);
                if available < required {
                    assert!(
                        matches!(result,Err(SnapshotError::Fault(Fault::Exhausted(id))) if id==resource),
                        "{name} {resource:?}: {result:?}"
                    );
                } else {
                    assert_eq!(result.unwrap(), new);
                }
            }
        }
        for (genuine, stale) in [(image, new), (next, old)] {
            let mut fields = atoms(Input::new(Encoding::Fixed, genuine.fixed));
            fields[11] = Atom::U64(u64::try_from(stale).unwrap());
            let mut stream = Output::new(Encoding::Fixed);
            for field in fields {
                stream.write(field).unwrap();
            }
            let result = genuine.verify(stream.input(), &Policy::permissive());
            assert!(
                matches!(
                    result,
                    Err(SnapshotError::Fault(Fault::Bytecode(
                        BytecodeError::WorkMismatch
                    )))
                ),
                "{name} {stale}: {result:?}"
            );
        }
    }
}

// Historical packed programs end in 14-byte instructions. Restrict this
// inspection to the archived records in the host, outside the interpreter.
fn instructions(fields: &mut [Atom]) -> &mut [[Atom; 14]] {
    let Atom::U32(count) = fields[7] else {
        panic!("missing instruction count")
    };
    let start = fields.len() - 14 * usize::try_from(count).unwrap();
    let (records, []) = fields[start..].as_chunks_mut() else {
        panic!("partial instruction")
    };
    records
}

fn strict_stores(fields: &mut [Atom], parameters: &[usize]) {
    let code = instructions(fields);
    for &pc in parameters {
        assert_eq!(code[pc - 1][0], Atom::U8(25)); // Argument
        assert_eq!(code[pc][..2], [Atom::U8(11), Atom::U8(0)]); // StoreName
        code[pc][1] = Atom::U8(1);
    }
}

// Derive expected selector positions from two authentic adjacent writers.
// Every other byte, including names, registers and branch targets, must agree.
fn parameter_changes(before: &Image, after: &Image) -> Vec<usize> {
    assert_eq!((before.ordinal, after.ordinal), (686, 687));
    let mut old = before.fields();
    let mut new = after.fields();
    let mut positions = Vec::new();
    for (pc, (a, b)) in instructions(&mut old)
        .iter()
        .zip(instructions(&mut new).iter())
        .enumerate()
    {
        if a != b {
            positions.push(pc);
        }
    }
    old[1] = Atom::U32(7);
    strict_stores(&mut old, &positions);
    assert_eq!(old, new, "{} at 6→7", before.name);
    positions
}

/// Reconstruct the exact 6→7 selector changes and replay them from every
/// earlier origin. Each export crosses codecs and runs in another fresh realm.
#[test]
fn simple_parameters_across_strict_assignment_writers() {
    let images = images(PARAMETERS);
    assert_eq!(PARAMETERS.cases.lines().count(), 22);
    let mut restored = 0;
    let mut upgrades = 0;
    let mut edges = 0;
    let mut selectors = 0;
    for line in PARAMETERS.cases.lines() {
        let probe = Probe::new(line);
        probe.execute_fresh();
        let history: Vec<_> = images.iter().filter(|i| i.name == probe.name).collect();
        let [first, .., before, after] = history.as_slice() else {
            panic!("incomplete history")
        };
        // Earlier compilers could not write these two sources.
        let first_writer = match probe.name {
            "two_yields" => 455,
            "fields" => 619,
            _ => 313,
        };
        assert_eq!(first.ordinal, first_writer);
        let positions = parameter_changes(before, after);
        selectors += positions.len();
        edges += transitions(probe.name, &images, &positions, PARAMETERS.through);
        for image in history {
            if image.ambiguous() {
                // The parameter role is known, the global declaration isn't.
                image.check_incompatible();
                continue;
            }
            if image.version < 7 && !positions.is_empty() {
                upgrades += 1;
            }
            image.check(&probe, &positions);
            restored += 1;
        }
    }
    assert_eq!((restored, upgrades, edges, selectors), (192, 122, 108, 26));
}

/// The last sloppy and first strict stores have the same verification
/// cost. Only the older writer incurs the extra function and arguments scan.
#[test]
fn strict_parameter_costs() {
    let images = images(PARAMETERS);
    for (ordinal, scan) in [(686, 1 + 2 * 31 + 9), (687, 0)] {
        let image = images
            .iter()
            .find(|i| i.ordinal == ordinal && i.name == "unmapped")
            .unwrap();
        let fields = image.fields();
        // One header, 21 constants, 40 instructions, one function. The
        // function starts at PC 9 and binds the nine-unit name "arguments".
        assert_eq!(fields[4], Atom::U64(96));
        assert_eq!(fields[6], Atom::U32(21));
        assert_eq!(fields[7], Atom::U32(40));
        assert_eq!(fields[9], Atom::U32(1));
        assert_eq!(fields[10], Atom::U32(0));
        assert_eq!(image.work, 115);
        let travel = 63 * CodeUpgrade::image(image.version).unwrap().steps().len();
        let verification = travel + scan + 6 * 40 + image.work;
        for (resource, cost) in [
            (Resource::VerifyWork, verification),
            (Resource::SnapshotWork, fields.len() + 96 + verification),
        ] {
            for (codec, data) in [
                (Encoding::Fixed, image.fixed),
                (Encoding::Varint, image.varint),
            ] {
                for mut policy in [Policy::default(), Policy::permissive()] {
                    policy.set(resource, Limit::Finite(cost - 1));
                    let short = image.verify(Input::new(codec, data), &policy);
                    assert!(
                        matches!(short, Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource)
                    );
                    policy.set(resource, Limit::Finite(cost));
                    assert_eq!(
                        image.verify(Input::new(codec, data), &policy).unwrap(),
                        image.work
                    );
                }
            }
        }
    }
}

/// A post-transition declaration with a sloppy store must fail current
/// verification even when its bytes otherwise match a valid older prologue.
#[test]
fn strict_parameter_upgrade_does_not_accept_a_stale_v7_store() {
    let images = images(PARAMETERS);
    let image = images
        .iter()
        .find(|i| i.ordinal == 687 && i.name == "unmapped")
        .unwrap();
    let mut fields = image.fields();
    let code = instructions(&mut fields);
    assert_eq!(code[17][..2], [Atom::U8(11), Atom::U8(1)]);
    code[17][1] = Atom::U8(0);
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut output = Output::new(encoding);
        for &field in &fields {
            output.write(field).unwrap();
        }
        for policy in [Policy::default(), Policy::permissive()] {
            assert!(matches!(
                image.verify(output.input(), &policy),
                Err(SnapshotError::Fault(Fault::Bytecode(
                    BytecodeError::Operand
                )))
            ));
        }
    }
}

/// An import can repair the last function before discovering a wrong name
/// in the first. Neither partial repairs nor reservations may escape.
#[test]
fn partial_parameter_repair_never_publishes_a_program() {
    let corpus = images(PARAMETERS);
    let pair = [686, 687].map(|ordinal| {
        corpus
            .iter()
            .find(|i| i.ordinal == ordinal && i.name == "nested")
            .unwrap()
    });
    let [before, after] = pair;
    let positions = parameter_changes(before, after);
    let [outer, inner] = positions[..] else {
        panic!("expected two formal stores")
    };
    let mut fields = before.fields();
    let code = instructions(&mut fields);
    assert_ne!(&code[outer][2..6], &code[inner][2..6]);
    let other = code[inner];
    code[outer][2..6].copy_from_slice(&other[2..6]);

    let expected = CodeStep::StrictAssignments.incompatible(CodeRecord::Instruction);
    for (encoding, original) in [
        (Encoding::Fixed, before.fixed),
        (Encoding::Varint, before.varint),
    ] {
        let mut wrong = Output::new(encoding);
        for &field in &fields {
            wrong.write(field).unwrap();
        }
        for policy in [Policy::default(), Policy::permissive()] {
            let error = before.verify(wrong.input(), &policy).unwrap_err();
            assert!(matches!(error, SnapshotError::CodeMigration(e) if e == expected));
            assert_eq!(
                std::error::Error::source(&error).unwrap().downcast_ref(),
                Some(&expected)
            );
            assert_eq!(
                before
                    .verify(Input::new(encoding, original), &policy)
                    .unwrap(),
                after.work
            );
        }
    }
}

/// Bytecode 11–13 recorded every verifier phase. The independent cost
/// of restoring declaration and catch roles cannot justify a forged claim.
#[test]
fn complete_old_claim_still_requires_scope_upgrade() {
    let images = images(ORIGINAL);
    for version in [11, 12, 13] {
        let steps = CodeUpgrade::image(version).unwrap().steps();
        for (name, units) in [("handler", 0), ("closure", "make".len())] {
            let image = images
                .iter()
                .find(|i| i.version == version && i.name == name)
                .unwrap();
            let fields = image.fields();
            let count = |slot| {
                let Atom::U32(value) = fields[slot] else {
                    panic!()
                };
                usize::try_from(value).unwrap()
            };
            let Atom::U64(source) = fields[4] else {
                panic!()
            };
            let travel = steps.len() * (1 + count(6) + count(7) + count(9) + count(10));
            let verify = image.work + travel + 6 * count(7) + units;
            let snapshot = fields.len() + usize::try_from(source).unwrap() + verify;
            for (codec, input) in [
                (Encoding::Fixed, image.fixed),
                (Encoding::Varint, image.varint),
            ] {
                for policy in [Policy::default(), Policy::permissive()] {
                    for (resource, cost) in [
                        (Resource::VerifyWork, verify),
                        (Resource::SnapshotWork, snapshot),
                    ] {
                        for limit in [0, cost - 1, cost, cost + 1] {
                            let mut ceiling = policy.clone();
                            ceiling.set(resource, Limit::Finite(limit));
                            let result = image.verify(Input::new(codec, input), &ceiling);
                            if limit < cost {
                                assert!(
                                    matches!(result, Err(SnapshotError::Fault(Fault::Exhausted(id))) if id==resource),
                                    "v{version} {name} {resource:?} {result:?}"
                                );
                            } else {
                                assert_eq!(result.unwrap(), image.work);
                            }
                        }
                    }
                    for claim in [image.work - 1, image.work + 1, verify] {
                        let mut forged = Output::new(codec);
                        for (i, &field) in fields.iter().enumerate() {
                            forged
                                .write(if i == 11 {
                                    Atom::U64(u64::try_from(claim).unwrap())
                                } else {
                                    field
                                })
                                .unwrap();
                        }
                        assert!(matches!(
                            image.verify(forged.input(), &policy),
                            Err(SnapshotError::Fault(Fault::Bytecode(
                                BytecodeError::WorkMismatch
                            )))
                        ));
                    }
                }
            }
        }
    }
}
