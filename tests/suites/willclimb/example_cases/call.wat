(module
  (import "app" "echo" (func $echo (param i32) (result i32)))
  (memory 0 1)
  (func (export "run") (result i32)
    i32.const 41
    call $echo
    i32.const 1
    memory.grow
    drop
    i32.const 1
    i32.add))
