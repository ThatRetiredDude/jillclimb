(module
  (memory (export "mem") 1 3 shared)
  (func (export "grow")
    (drop
      (memory.grow
        (i32.const 1)))
    (i32.store8
      (i32.const 65536)
      (i32.const 99)))
  (func (export "read") (result i32)
    (i32.load8_u
      (i32.const 0))))
