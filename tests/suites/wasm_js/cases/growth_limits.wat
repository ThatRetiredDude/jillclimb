(module
  (table 0 funcref)
  (memory i64 0)
  (func (export "check") (result i32 i64)
    ref.null func
    i32.const 10000001
    table.grow 0
    i64.const 262145
    memory.grow))
