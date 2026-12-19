(module
  (memory (export "a") 1)
  (memory $b (export "b") 1 3)
  (func (export "write")
    (i32.store8
      (i32.const 0)
      (i32.const 42))
    (drop
      (memory.grow $b
        (i32.const 1))))
  (func (export "read") (result i32)
    (i32.load8_u
      (i32.const 0))))
