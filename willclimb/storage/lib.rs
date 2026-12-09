//! Fallible, in-memory storage supplied by the embedder.
#![no_std]
#![forbid(unsafe_code)]

/// An empty buffer requires no allocation. These operations must not perform I/O.
pub trait Storage: Sync {
    type Buffer<T: Send + Sync>: Buffer<T>;
    fn buffer<T>(&self) -> Self::Buffer<T>
    where
        T: Send + Sync;
    fn cancelled(&self) -> bool;
}

/// Exclusive, stable initialized elements. Only reserve may allocate. On
/// failure the previous contents and capacity must remain intact.
pub trait Buffer<T>: AsRef<[T]> + AsMut<[T]> + Send + Sync {
    /// Reserve an absolute element count. The host bounds allocator overhead.
    fn reserve(&mut self, capacity: usize) -> Result<(), Allocation>;
    fn push(&mut self, item: T) -> Result<(), Allocation>;
    fn fill(&mut self, n: usize, value: T) -> Result<(), Allocation>
    where
        T: Copy,
    {
        for _ in 0..n {
            self.push(value)?;
        }
        Ok(())
    }
    fn pop(&mut self) -> Option<T>;
    fn truncate(&mut self, len: usize);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Allocation;
