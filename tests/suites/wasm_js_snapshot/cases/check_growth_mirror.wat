(module
  (memory (export "mem") 1 2)
  (global $version (mut i32)
    (i32.const 1))
  (func (export "change") (param i32)
    (i32.store8
      (i32.const 0)
      (i32.const 22))
    (global.set $version
      (i32.const 2))
    (drop
      (memory.grow
        (local.get 0))))
  (func (export "read") (result i32)
    (i32.add
      (i32.mul
        (global.get $version)
        (i32.const 1000))
      (i32.load8_u
        (i32.const 0)))))
