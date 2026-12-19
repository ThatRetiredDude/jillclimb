(module
  (memory 1)
  (data
    (i32.const 0) "A")
  (data
    (i32.const 0) "B")
  (data "")
  (func (export "read") (result i32)
    i32.const 0
    i32.load8_u))
