(module
  (func (export "good") (result i32)
    i32.const 42)
  (func (export "wrong") (result i64)
    i64.const 99))
