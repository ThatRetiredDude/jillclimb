(module
  (global (export "g") (mut i32)
    (i32.const 7))
  (global $private (mut i32)
    (i32.const 99))
  (func (export "read") (result i32 i32)
    (global.get 0)
    (global.get $private)))
