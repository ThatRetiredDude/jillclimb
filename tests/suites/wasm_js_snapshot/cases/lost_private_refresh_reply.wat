(module
  (memory (export "mem") 1)
  (func (export "write")
    (i32.store8
      (i32.const 0)
      (i32.const 41)))
  (func (export "read") (result i32)
    (i32.load8_u
      (i32.const 0))))
