//! Public and private class method definitions.
#![no_std]

use core::convert::Infallible;

use jillclimb_lower_core::{
    ConstantId, Emitter, FunctionId, Instruction, MethodKind, Pass, PrivateMethodKind, Register,
    Slot, Task,
};
use jillclimb_policy::Fault;
use jillclimb_syntax::{Kind, Node};

/// The destination determines the method definition instruction.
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
    pub fn define<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        member: Node,
        key: Node,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task> + Slot<jillclimb_lower_function::Step>,
    {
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

enum Role {
    Method,
    Getter,
    Setter,
}
