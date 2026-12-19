(module
  (memory (export "mem") 1 2)
  (func (export "write")
    (drop
      (memory.grow
        (i32.const 0)))
    (i32.store8
      (i32.const 0)
      (i32.const 42)))
  (func (export "read") (result i32)
    (i32.load8_u
      (i32.const 0))))
