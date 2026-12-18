(module
  (memory $s (export "s") 1 2 shared)
  (memory $b (export "b") 1)
  (func (export "grow")
    i32.const 1
    memory.grow $s
    drop
    i32.const 0
    memory.grow $b
    drop
    i32.const 0
    i32.const 42
    i32.store8 $s)
  (func (export "read") (result i32)
    i32.const 0
    i32.load8_u $s)
  (func (export "notify") (result i32)
    i32.const 65536
    i32.const 1
    memory.atomic.notify $s))
