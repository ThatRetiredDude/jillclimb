(module
  (import "app" "callback" (func $js (result i32)))
  (memory (export "mem") 1 2)
  (func (export "run") (result i32)
    i32.const 0
    i32.const 17
    i32.store8
    call $js)
  (func (export "read") (result i32)
    i32.const 0
    i32.load8_u)
  (func (export "grow")
    i32.const 1
    memory.grow
    drop)
  (func (export "trap")
    i32.const 0
    i32.const 83
    i32.store8
    unreachable))
