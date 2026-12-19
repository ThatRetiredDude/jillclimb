(module
  (global i32
    (i32.const 7))
  (global i32
    (i32.const 9))
  (global i32
    (i32.const 0))
  (func (export "read") (result i32)
    global.get 0))
