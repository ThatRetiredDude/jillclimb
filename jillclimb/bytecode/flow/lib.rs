//! Check frame-relative lexical depths on all reachable control-flow edges.
#![forbid(unsafe_code)]
#![no_std]

use policy::{Budget, Fault, Host, Resource};
use records::{BinaryOp, Encoding, Function, FunctionId, INSTRUCTION_BYTES, Instruction};
use sections::Image;

// Both an ordinal and the number of preceding scope entries are strictly
// less than the u32 instruction count. A back edge cannot increase depth.
const NONE: u32 = u32::MAX;

/// Opaque temporary state for one instruction. The verifier initializes
/// every slot and releases the whole worklist before exposing a program.
#[derive(Clone, Copy)]
pub struct VerificationSlot {
    depth: u32,
    handler: u32,
    next: u32,
}

impl Default for VerificationSlot {
    fn default() -> Self {
        Self {
            depth: NONE,
            handler: NONE,
            next: NONE,
        }
    }
}

struct Flow<'a> {
    code: &'a [[u8; INSTRUCTION_BYTES]],
    slots: &'a mut [VerificationSlot],
    pending: u32,
}

impl Flow<'_> {
    fn instruction(&self, at: u32) -> Option<Instruction> {
        Instruction::decode(self.code.get(usize::try_from(at).ok()?)?)
    }

    fn slot(&self, at: u32) -> Option<VerificationSlot> {
        self.slots.get(usize::try_from(at).ok()?).copied()
    }

    /// The active handler is the last preceding one whose target is ahead,
    /// even on paths that skipped the handler instruction. Its own slot
    /// links to the preceding handler. Pop each expired region at most once.
    fn initialize<H>(&mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let mut handler = NONE;
        let mut end = 0;
        for (i, bytes) in self.code.iter().enumerate() {
            budget.check(host)?;
            let at = u32::try_from(i).map_err(|_| Fault::Overflow)?;
            while handler != NONE && at >= end {
                budget.charge(host, Resource::VerifyWork, 1)?;
                handler = self.slot(handler).ok_or(Fault::InvalidState)?.handler;
                if handler != NONE {
                    let Some(Instruction::Handler { target, .. }) = self.instruction(handler)
                    else {
                        return Err(Fault::InvalidState);
                    };
                    end = target.0;
                }
            }
            *self.slots.get_mut(i).ok_or(Fault::Capacity)? = VerificationSlot {
                handler,
                ..VerificationSlot::default()
            };
            if let Instruction::Handler { target, .. } =
                Instruction::decode(bytes).ok_or(Fault::InvalidState)?
            {
                handler = at;
                end = target.0;
            }
        }
        Ok(())
    }

    /// Enqueue on first discovery. Every later edge, including a back edge,
    /// must agree on the frame-relative depth at the destination.
    fn reach(&mut self, at: u32, depth: u32) -> Option<()> {
        if depth == NONE {
            return None;
        }
        let slot = self.slots.get_mut(usize::try_from(at).ok()?)?;
        if slot.depth == NONE {
            slot.depth = depth;
            slot.next = self.pending;
            self.pending = at;
        }
        (slot.depth == depth).then_some(())
    }

    fn step(&mut self) -> Option<()> {
        let at = self.pending;
        let slot = self.slot(at)?;
        self.pending = slot.next;
        let instruction = self.instruction(at)?;
        let depth = slot.depth;
        if slot.handler != NONE && can_throw(instruction) {
            let Instruction::Handler { target, scopes, .. } = self.instruction(slot.handler)?
            else {
                return None;
            };
            if scopes > depth {
                return None;
            }
            self.reach(target.0, scopes)?;
        }

        if matches!(
            instruction,
            Instruction::Return { .. } | Instruction::Throw { .. } | Instruction::DeleteSuper
        ) {
            return Some(());
        }
        if let Instruction::Jump { target } = instruction {
            return self.reach(target.0, depth);
        }
        if let Instruction::Branch { target, .. }
        | Instruction::Yield {
            returned: target, ..
        }
        | Instruction::YieldResult {
            returned: target, ..
        } = instruction
        {
            self.reach(target.0, depth)?;
        }
        self.reach(at.checked_add(1)?, depth_after(instruction, depth)?)
    }
}

/// If every instruction accepts and preserves the frame base, every
/// reachable depth is zero, so no worklist or extra storage is required.
pub const fn needs_depth(instruction: Instruction) -> bool {
    !matches!(depth_after(instruction, 0), Some(0))
}

const fn depth_after(instruction: Instruction, depth: u32) -> Option<u32> {
    if matches!(
        instruction,
        Instruction::EnterWith { .. }
            | Instruction::EnterScope
            | Instruction::EnterBody {
                parameter_expressions: true
            }
    ) {
        return depth.checked_add(1);
    }
    if matches!(instruction, Instruction::LeaveScope) {
        return depth.checked_sub(1);
    }
    if matches!(
        instruction,
        Instruction::CloneScope | Instruction::StoreBlockFunction { .. }
    ) && depth == 0
    {
        return None;
    }
    if let Instruction::Handler { scopes, .. } = instruction
        && scopes > depth
    {
        return None;
    }
    Some(depth)
}

/// Structural verification has already isolated function regions. Start
/// each at its own frame base. Only reachable paths must agree on depths.
pub fn verify<H>(
    host: &H,
    budget: &mut Budget,
    image: &Image,
    bytes: &[u8],
    slots: &mut [VerificationSlot],
) -> Result<(), Fault<H::Error>>
where
    H: Host,
{
    let (code, []) = bytes
        .get(image.instructions())
        .ok_or(Fault::Capacity)?
        .as_chunks::<INSTRUCTION_BYTES>()
    else {
        return Err(Fault::InvalidState);
    };
    if code.len() != slots.len() {
        return Err(Fault::Capacity);
    }
    let mut flow = Flow {
        code,
        slots,
        pending: NONE,
    };
    flow.initialize(host, budget)?;
    flow.reach(0, 0).ok_or(Fault::InvalidState)?;
    for id in 0..image.sections.functions {
        budget.charge(host, Resource::VerifyWork, 1)?;
        let range = image.function(FunctionId(id)).ok_or(Fault::InvalidState)?;
        let function = Function::decode(bytes.get(range).ok_or(Fault::Capacity)?)
            .ok_or(Fault::InvalidState)?;
        flow.reach(function.entry.0, 0).ok_or(Fault::InvalidState)?;
    }
    while flow.pending != NONE {
        budget.charge(host, Resource::VerifyWork, 1)?;
        flow.step().ok_or(Fault::InvalidState)?;
    }
    budget.check(host)
}

/// Abrupt exits can unwind scopes before transferring control. The ensuing
/// jumps, moves and strict completion-tag comparisons cannot enter a catch.
const fn can_throw(instruction: Instruction) -> bool {
    !matches!(
        instruction,
        Instruction::EnterScope
            | Instruction::EnterBody { .. }
            | Instruction::LeaveScope
            | Instruction::CloneScope
            | Instruction::Handler { .. }
            | Instruction::Jump { .. }
            | Instruction::Branch { .. }
            | Instruction::Return { .. }
            | Instruction::Move { .. }
            | Instruction::Binary {
                op: BinaryOp::StrictEqual | BinaryOp::StrictNotEqual,
                ..
            }
            | Instruction::LoadConstant { .. }
            | Instruction::GeneratorStart
    )
}
