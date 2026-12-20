//! Format captured guest frames with their source locations and host labels.
#![no_std]
#![forbid(unsafe_code)]

use core::fmt::{self, Write as _};
use core::pin::pin;

use jillclimb_bytecode::{TopLevel as Program, TopLevelOptions as CompileOptions};
use jillclimb_parsed::{CompileError, LowerAccess};
use jillclimb_parser::{GrammarAccess, ParseHost};
use jillclimb_policy::Policy;
use jillclimb_vm::{ExceptionTrace, Realm, Runtime};

pub use jillclimb_parsed::SourceSite;

/// A compiled program and the source and site table it borrows for diagnostics.
pub struct MappedProgram<'a, B> {
    program: Program<B>,
    source: &'a str,
    sites: &'a [SourceSite],
    needed: usize,
}

impl<B> MappedProgram<'_, B> {
    /// Execute this exact image with [`Realm::execute_with_trace`].
    pub const fn program(&self) -> &Program<B> {
        &self.program
    }

    /// Total site slots needed for this compilation, including any omitted.
    pub const fn sites_needed(&self) -> usize {
        self.needed
    }

    /// Format a trace from executing [`Self::program`] on `realm`. The formatter
    /// cannot detect a trace from another run and may show false locations.
    ///
    /// Run only after evaluation. This host-side operation allocates nothing
    /// and reads no guest properties. Bound the output and frame count. Each
    /// located frame scans a prefix of the source outside guest fuel.
    ///
    /// Lines and columns start at one. Columns count UTF-16 code units.
    /// Unmapped instructions omit coordinates. Frames from other programs
    /// show `<unknown>` for the file, as do all frames if the root is missing.
    /// Labels escape controls, line separators, `@` and backslashes.
    pub const fn display_trace<'a, H>(
        &'a self,
        realm: &'a Realm<'_, H>,
        file: &'a str,
        trace: &'a ExceptionTrace<'_>,
    ) -> TraceDisplay<'a>
    where
        H: Runtime,
    {
        TraceDisplay {
            instance: realm.name(),
            file,
            trace,
            source: self.source,
            sites: self.sites,
        }
    }
}

/// Borrowed, allocation-free default rendering of a host exception trace.
/// Construct with [`MappedProgram::display_trace`], then format with `{}`.
pub struct TraceDisplay<'a> {
    instance: Option<&'a str>,
    file: &'a str,
    trace: &'a ExceptionTrace<'a>,
    source: &'a str,
    sites: &'a [SourceSite],
}

impl TraceDisplay<'_> {
    fn location(&self, instruction: u32) -> Option<(usize, usize)> {
        let index = self
            .sites
            .binary_search_by_key(&instruction, |s| s.instruction)
            .ok()?;
        let end = usize::try_from(self.sites.get(index)?.offset).ok()?;
        let prefix = self.source.get(..end)?;
        let (mut line, mut column) = (1usize, 1usize);
        let mut cr = false;
        for ch in prefix.chars() {
            match ch {
                '\n' if cr => {}
                '\n' | '\r' | '\u{2028}' | '\u{2029}' => {
                    line = line.checked_add(1)?;
                    column = 1;
                }
                _ => column = column.checked_add(ch.len_utf16())?,
            }
            cr = ch == '\r';
        }
        Some((line, column))
    }
}

impl fmt::Display for TraceDisplay<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let trace = self.trace;
        let root = trace
            .frames()
            .last()
            .map(|(frame, _)| frame)
            .filter(|frame| !trace.truncated() && frame.function.is_none());
        for (index, (frame, name)) in trace.frames().enumerate() {
            if index != 0 {
                out.write_char('\n')?;
            }
            if root.is_some_and(|top| core::ptr::eq(frame, top)) {
                label(out, self.instance.unwrap_or("<script>").chars())?;
            } else if let Some(units) = name {
                label(
                    out,
                    char::decode_utf16(units.iter().copied())
                        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)),
                )?;
                if frame.name_truncated {
                    out.write_char('…')?;
                }
            } else {
                out.write_str("<anonymous>")?;
            }
            out.write_char('@')?;
            if root.is_none_or(|top| top.program != frame.program) {
                out.write_str("<unknown>")?;
                continue;
            }
            label(out, self.file.chars())?;
            if let Some((line, column)) = self.location(frame.instruction) {
                out.write_char(':')?;
                jillclimb_decimal::write_unsigned(out, line)?;
                out.write_char(':')?;
                jillclimb_decimal::write_unsigned(out, column)?;
            }
        }
        Ok(())
    }
}

/// Record source locations for calls, constructor invocations and throw operands.
/// This work counts against the compile budget. If `sites` fills up, compilation
/// keeps the prefix in instruction order. [`MappedProgram::sites_needed`] reports
/// the total. Use an empty buffer to count sites.
///
/// The table stays out of bytecode, caches and snapshots. Its contents are
/// unspecified if compilation fails or is cancelled.
pub async fn compile_with_sites<'a, H>(
    host: &H,
    source: &'a str,
    options: CompileOptions,
    policy: &Policy,
    sites: &'a mut [SourceSite],
) -> Result<MappedProgram<'a, H::BytecodeBuffer>, CompileError<H::GrammarError>>
where
    H: ParseHost + LowerAccess<CodeError = <H as GrammarAccess>::GrammarError>,
{
    let (program, needed) = pin!(jillclimb_parsed::compile(
        host,
        source,
        options,
        policy,
        Some(sites)
    ))
    .await?;
    let sites = sites.get(..needed).unwrap_or(sites);
    Ok(MappedProgram {
        program,
        source,
        sites,
        needed,
    })
}

// Labels can contain guest-controlled text. Keep one unambiguous line per frame.
fn label(out: &mut impl fmt::Write, text: impl Iterator<Item = char>) -> fmt::Result {
    for ch in text {
        if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
            for escaped in ch.escape_default() {
                out.write_char(escaped)?;
            }
        } else {
            if matches!(ch, '@' | '\\') {
                out.write_char('\\')?;
            }
            out.write_char(ch)?;
        }
    }
    Ok(())
}
