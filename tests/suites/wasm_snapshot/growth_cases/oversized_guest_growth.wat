(module
  (memory i64 1)
  (table i64 1 funcref)
  (func (export "try") (result i64 i64 i64 i64)
    (memory.grow
      (i64.const -1))
    (table.grow
      (ref.null func)
      (i64.const -1))
    (memory.size)
    (table.size)))
