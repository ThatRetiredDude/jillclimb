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

    /// Optional module and instance bounds for this embedding. Keep them
    /// stable over the store's lifetime. Restores use the receiving host.
    fn limits(&self) -> Option<&EmbeddingLimits> {
        None
    }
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

/// Inclusive bounds in addition to Core validation and metered storage.
/// The default permits every representable size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EmbeddingLimits {
    pub module_bytes: usize,
    pub types: usize,
    pub recursion_groups: usize,
    /// Number of edges from a subtype to its root.
    pub subtype_depth: usize,
    pub struct_fields: usize,
    pub functions: usize,
    pub imports: usize,
    pub exports: usize,
    pub globals: usize,
    pub tags: usize,
    pub function_bytes: usize,
    pub parameters: usize,
    pub results: usize,
    /// Includes parameters.
    pub locals: usize,
    pub fixed_array_elements: u32,
    pub tables: usize,
    pub memories: usize,
    pub data_segments: usize,
    /// Maximum declared minimum table size.
    pub table_minimum: u64,
    pub segment_elements: usize,
    pub declared_memory_pages: u64,
    /// Live pages per memory, including initial allocation and growth.
    pub memory_pages: usize,
    /// Live elements per table, including initial allocation and growth.
    pub table_elements: usize,
}

impl Default for EmbeddingLimits {
    fn default() -> Self {
        Self {
            module_bytes: usize::MAX,
            types: usize::MAX,
            recursion_groups: usize::MAX,
            subtype_depth: usize::MAX,
            struct_fields: usize::MAX,
            functions: usize::MAX,
            imports: usize::MAX,
            exports: usize::MAX,
            globals: usize::MAX,
            tags: usize::MAX,
            function_bytes: usize::MAX,
            parameters: usize::MAX,
            results: usize::MAX,
            locals: usize::MAX,
            fixed_array_elements: u32::MAX,
            tables: usize::MAX,
            memories: usize::MAX,
            data_segments: usize::MAX,
            table_minimum: u64::MAX,
            segment_elements: usize::MAX,
            declared_memory_pages: u64::MAX,
            memory_pages: usize::MAX,
            table_elements: usize::MAX,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Allocation;
