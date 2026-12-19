(module
  (memory (export "mem") 1)
  (global $n (export "n") (mut i32)
    (i32.const 0))
  (func (export "write")
    (global.set $n
      (i32.add
        (global.get $n)
        (i32.const 1)))
    (i32.store8
      (i32.const 0)
      (i32.const 42)))
  (func (export "read") (result i32)
    (i32.load8_u
      (i32.const 0))))
