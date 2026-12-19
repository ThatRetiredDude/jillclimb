(module
  (memory (export "m") i64 1 1)
  (func (export "read") (result i32)
    i64.const 0
    i32.load8_u))
