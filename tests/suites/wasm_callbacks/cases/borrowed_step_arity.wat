(module
  (import "" "" (func $call (param i32 i32) (result i32)))
  (func (export "call") (result i32 i32)
    i32.const 7
    i32.const 12
    call $call
    i32.const 12))
