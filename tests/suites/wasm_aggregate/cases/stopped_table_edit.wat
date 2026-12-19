(module
  (table (export "t") 1 2 funcref)
  (table 0 funcref)
  (table 0 funcref)
  (table 0 funcref)
  (table 0 funcref)
  (func (export "answer") (result i32)
    i32.const 42)
  (func (export "call") (result i32)
    i32.const 0
    call_indirect (result i32)))
