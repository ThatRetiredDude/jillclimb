(module
  (global (mut i32)
    (i32.const 2))
  (table 1 externref)
  (func (export "peek") (result i32 i32 i32)
    global.get 0
    i32.const 0
    table.get 0
    ref.is_null
    table.size 0))
