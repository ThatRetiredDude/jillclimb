(module
  (import "" "" (func $f (result i32)))
  (func (export "call") (result i32)
    i32.const 7
    i32.const 9
    i32.const 1
    drop
    call $f
    drop
    drop))
