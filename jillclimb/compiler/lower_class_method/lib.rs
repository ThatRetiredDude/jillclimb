//! Class method definitions and the synthetic method bodies of auto-accessors.
#![no_std]

use core::convert::Infallible;

use jillclimb_bytecode::{
    CodeHost, Constant, ConstantId, Function, FunctionId, FunctionKind, Instruction, MethodKind,
    PrivateMethodKind, Register,
};
use jillclimb_lower_core::{Pass, Slot, Task};
use jillclimb_policy::Fault;
use jillclimb_syntax::{Kind, Node};

/// Both ordinary and synthetic methods use the same property definition rules.
#[derive(Clone, Copy)]
pub enum Home {
    Public {
        object: Register,
        key: Register,
    },
    Private {
        class: Register,
        name: ConstantId,
        is_static: bool,
    },
}

impl Home {
    pub fn define<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        member: Node,
        key: Node,
    ) -> Result<(), Fault<Infallible>>
    where
        H: CodeHost,
        F: Slot<Task> + Slot<Step> + Slot<jillclimb_lower_function::Step>,
    {
        if member.kind == Kind::AutoAccessor {
            let backing = backing_name(pass, member.span.start)?;
            let get = pass.defer(Register(0), Step::Get(backing))?;
            let set = pass.defer(Register(0), Step::Set(backing))?;
            pass.emit(self.definition(Role::Getter, get))?;
            pass.emit(self.definition(Role::Setter, set))?;
            return Ok(());
        }
        let role = if member.kind == Kind::Method {
            Role::Method
        } else if member.kind == Kind::Getter {
            Role::Getter
        } else if member.kind == Kind::Setter {
            Role::Setter
        } else {
            return Err(Fault::InvalidState);
        };
        let function =
            jillclimb_lower_function::method(pass, key.next.ok_or(Fault::InvalidState)?, None)?;
        pass.emit(self.definition(role, function))?;
        Ok(())
    }

    const fn definition(self, role: Role, function: FunctionId) -> Instruction {
        match self {
            Self::Public { object, key } => Instruction::DefineMethod {
                object,
                key,
                function,
                kind: match role {
                    Role::Method => MethodKind::ClassMethod,
                    Role::Getter => MethodKind::ClassGetter,
                    Role::Setter => MethodKind::ClassSetter,
                },
            },
            Self::Private {
                class,
                name,
                is_static,
            } => Instruction::DefinePrivateMethod {
                class,
                name,
                function,
                kind: match (role, is_static) {
                    (Role::Method, false) => PrivateMethodKind::InstanceMethod,
                    (Role::Method, true) => PrivateMethodKind::StaticMethod,
                    (Role::Getter, false) => PrivateMethodKind::InstanceGetter,
                    (Role::Getter, true) => PrivateMethodKind::StaticGetter,
                    (Role::Setter, false) => PrivateMethodKind::InstanceSetter,
                    (Role::Setter, true) => PrivateMethodKind::StaticSetter,
                },
            },
        }
    }
}

#[derive(Clone, Copy)]
pub enum Step {
    Get(ConstantId),
    Set(ConstantId),
}

impl Step {
    pub fn resume<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
    ) -> Result<(), Fault<Infallible>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let entry = pass.current();
        pass.emit(Instruction::This { dst })?;
        let length = match self {
            Self::Get(name) => {
                pass.emit(Instruction::GetPrivate {
                    dst,
                    object: dst,
                    name,
                })?;
                0
            }
            Self::Set(name) => {
                let value = pass.after(dst)?;
                pass.emit(Instruction::Argument {
                    dst: value,
                    index: 0,
                })?;
                pass.emit(Instruction::SetPrivate {
                    object: dst,
                    name,
                    value,
                })?;
                pass.load(dst, Constant::Undefined)?;
                1
            }
        };
        pass.emit(Instruction::Return { src: dst })?;
        pass.end_function(Function {
            kind: FunctionKind::Method,
            strict: true,
            entry,
            registers: 1,
            length,
            name: None,
            source_start: 0,
            source_end: 0,
        })
    }
}

enum Role {
    Method,
    Getter,
    Setter,
}

/// U+0000 cannot occur in an `IdentifierName`, even via an escape. The source
/// offset distinguishes elements with the same evaluated key. Declaring the
/// name in the class scope gives each evaluation a separate private identity.
pub fn backing_name<H, F>(
    pass: &mut Pass<'_, H, F>,
    at: u32,
) -> Result<ConstantId, Fault<Infallible>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let [a, b, c, d] = at.to_le_bytes();
    pass.string(
        [
            u16::from(b'#'),
            0,
            u16::from_le_bytes([a, b]),
            u16::from_le_bytes([c, d]),
        ]
        .into_iter(),
    )
}
