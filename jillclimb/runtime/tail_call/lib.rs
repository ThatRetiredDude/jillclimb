//! Recognize strict calls whose completion leaves the current function.
#![no_std]

use jillclimb_bytecode::{
    CallKind, Declaration, Function, FunctionKind, Instruction, Program, Register, Target,
};
use jillclimb_cursor::Cursor;
use jillclimb_handler::Handler;
use jillclimb_policy::{Budget, Cancellation, Resource, Stop};

pub const fn eligible(function: &Function) -> bool {
    function.strict
        && matches!(
            function.kind,
            FunctionKind::Normal | FunctionKind::Method | FunctionKind::Arrow
        )
}

/// These instructions cannot export the current scope. Name references stay in
/// private registers. Ordinary calls pass values, and an intervening activation
/// ends eligibility. Entering a lexical or catch scope creates no captures.
/// Direct eval, closures, parameter mapping, scope cloning, suspension and
/// new instructions are excluded.
pub const fn keeps_scope_private(instruction: &Instruction) -> bool {
    matches!(
        instruction,
        Instruction::LoadConstant { .. }
            | Instruction::Move { .. }
            | Instruction::Unary { .. }
            | Instruction::Binary { .. }
            | Instruction::Jump { .. }
            | Instruction::Branch { .. }
            | Instruction::Declare {
                kind: Declaration::Var | Declaration::Let | Declaration::Const,
                ..
            }
            | Instruction::EnterScope
            | Instruction::EnterCatchScope
            | Instruction::Initialize { .. }
            | Instruction::Handler { .. }
            | Instruction::Throw { .. }
            | Instruction::Argument { .. }
            | Instruction::StoreName { strict: true, .. }
            | Instruction::EnterBody {
                parameter_expressions: false
            }
            | Instruction::LoadName { .. }
            | Instruction::ResolveName { .. }
            | Instruction::GetResolved { .. }
            | Instruction::PutResolved { strict: true, .. }
            | Instruction::WithBase { .. }
            | Instruction::This { .. }
            | Instruction::Call { .. }
    )
}

/// Additional instructions that can create or mutate local records but
/// cannot export their identities. Calls can nest, so every callee checks
/// this same rule. Unknown instructions, closures, eval, parameter maps
/// and suspension all retain the environment prefix.
pub const fn local_until_return(instruction: &Instruction) -> bool {
    matches!(
        instruction,
        Instruction::Return { .. }
            | Instruction::Throw { .. }
            | Instruction::Declare { .. }
            | Instruction::Initialize { .. }
            | Instruction::StoreName { .. }
            | Instruction::PutResolved { .. }
            | Instruction::TypeofName { .. }
            | Instruction::EnterScope
            | Instruction::EnterCatchScope
            | Instruction::LeaveScope
            | Instruction::CloneScope
            | Instruction::NewObject { .. }
            | Instruction::NewArray { .. }
            | Instruction::DefineProperty { .. }
            | Instruction::GetProperty { .. }
            | Instruction::SetProperty { .. }
            | Instruction::DeleteProperty { .. }
            | Instruction::SetPrototype { .. }
            | Instruction::Construct { .. }
            | Instruction::Handler { .. }
            | Instruction::Rest { .. }
            | Instruction::NewTarget { .. }
            | Instruction::ToPropertyKey { .. }
            | Instruction::RegExp { .. }
            | Instruction::IteratorKey { .. }
            | Instruction::RequireObject { .. }
            | Instruction::RequireCoercible { .. }
            | Instruction::PatternNext { .. }
            | Instruction::ToString { .. }
            | Instruction::ForInStart { .. }
            | Instruction::ForInNext { .. }
            | Instruction::Arguments { mapped: false, .. }
            | Instruction::CopyDataProperties { .. }
            | Instruction::Template { .. }
            | Instruction::RequireCallable { .. }
    )
}

/// Require an unchanged return value and no enclosing exception handler.
/// Pending disposal, finally and iterator close contain other instructions.
/// Direct eval and construction have their own dispatch paths.
pub fn returns_call(
    cancel: &impl Cancellation,
    budget: &mut Budget,
    program: &Program<&[u8]>,
    cursor: &Cursor,
    destination: Register,
) -> Result<bool, Stop> {
    let Some(id) = cursor.function else {
        return Ok(false);
    };
    let function = program.function(id).ok_or(Stop::InvalidState)?;
    if !eligible(&function)
        || cursor.construct.is_some()
        || cursor.generator.is_some()
        || cursor.async_body.is_some()
    {
        return Ok(false);
    }
    let bounds = program.bounds(Some(id)).ok_or(Stop::InvalidState)?;
    let mut pc = cursor.pc.0;
    if pc < bounds.start.0 || pc >= bounds.end.0 {
        return Err(Stop::InvalidState);
    }
    let instruction = program.instruction(cursor.pc).ok_or(Stop::InvalidState)?;
    if !matches!(
        instruction,
        Instruction::Call { dst, .. } | Instruction::CallEval { dst, .. }
            | Instruction::CallList {
                dst, kind: CallKind::Call | CallKind::Eval | CallKind::StrictEval, ..
            } if dst == destination
    ) {
        return Ok(false);
    }
    let mut value = destination;
    let mut depth = cursor.depth;
    pc = pc.checked_add(1).ok_or(Stop::Overflow)?;
    while pc < bounds.end.0 {
        budget.spend(cancel, Resource::Fuel, 1)?;
        let instruction = program.instruction(Target(pc)).ok_or(Stop::InvalidState)?;
        if let Instruction::Return { src } = instruction {
            return Ok(src == value
                && Handler::find(cancel, budget, program, bounds, cursor.pc)?.is_none());
        }
        if let Instruction::Move { src, dst } = instruction
            && src == value
        {
            value = dst;
        } else if matches!(instruction, Instruction::LeaveScope) {
            depth = depth.checked_sub(1).ok_or(Stop::InvalidState)?;
        } else if let Instruction::Jump { target } = instruction
            && target.0 > pc
        {
            pc = target.0;
            continue;
        } else {
            return Ok(false);
        }
        pc = pc.checked_add(1).ok_or(Stop::Overflow)?;
    }
    Err(Stop::InvalidState)
}
