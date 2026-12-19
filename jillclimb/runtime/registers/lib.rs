//! Guest register and argument storage independent of cursor representation.
#![no_std]

use core::error::Error;
use core::future::Future;

use jillclimb_value::Value;

/// Provide exact, exclusive, stable storage for arguments and registers.
/// The same provider serves active and parked guest frames.
pub trait RegisterHost: Sync {
    type Registers: AsRef<[Value]> + AsMut<[Value]> + Send;
    type Error: Error + Send + 'static;

    fn registers(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::Registers, Self::Error>> + Send;
}

/// Select the register provider at a metered call boundary.
pub trait RegisterAccess: Sync {
    type StackError: Error + Send + 'static;
    type Values: RegisterHost<Error: Into<Self::StackError>>;

    fn register_provider(&self) -> &Self::Values;
}

pub type RegisterBuffer<H> = <<H as RegisterAccess>::Values as RegisterHost>::Registers;

/// The contiguous argument prefix and register suffix of a parked frame.
/// Only their dimensions survive a host request. Bind each new view separately.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WindowLayout {
    arguments: usize,
    slots: usize,
}

impl WindowLayout {
    pub fn new(arguments: usize, registers: usize) -> Option<Self> {
        let slots = arguments.checked_add(registers)?;
        Some(Self { arguments, slots })
    }

    pub const fn arguments(self) -> usize {
        self.arguments
    }

    pub const fn slots(self) -> usize {
        self.slots
    }

    pub fn split(self, values: &[Value]) -> Option<(&[Value], &[Value])> {
        let arguments = self.boundary(values.len())?;
        values.split_at_checked(arguments)
    }

    pub fn split_mut(self, values: &mut [Value]) -> Option<(&mut [Value], &mut [Value])> {
        let arguments = self.boundary(values.len())?;
        values.split_at_mut_checked(arguments)
    }

    const fn boundary(self, slots: usize) -> Option<usize> {
        if slots == self.slots {
            Some(self.arguments)
        } else {
            None
        }
    }
}

/// A parked image retains the exact layout used to fund its storage.
/// The host can change a view after admission. Check both views again
/// before staging argument and register values for later reads.
pub struct Image<B> {
    layout: WindowLayout,
    buffer: B,
}

impl<B> Image<B> {
    pub const fn new(layout: WindowLayout, buffer: B) -> Self {
        Self { layout, buffer }
    }

    pub const fn layout(&self) -> WindowLayout {
        self.layout
    }
}

impl<B: AsRef<[Value]>> Image<B> {
    pub fn read(&self) -> Option<&[Value]> {
        let values = self.buffer.as_ref();
        self.layout.boundary(values.len())?;
        Some(values)
    }
}

impl<B: AsRef<[Value]> + AsMut<[Value]>> Image<B> {
    pub fn write(&mut self) -> Option<(&mut [Value], &mut [Value])> {
        let start = self.read()?.as_ptr();
        let values = self.buffer.as_mut();
        if !values.is_empty() && values.as_ptr() != start {
            return None;
        }
        self.layout.split_mut(values)
    }
}
