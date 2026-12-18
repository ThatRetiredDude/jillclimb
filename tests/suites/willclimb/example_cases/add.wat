(module
  (global (export "count") (mut i32)
    (i32.const 0))
  (func (export "add") (param i32 i32) (result i32)
    global.get 0
    i32.const 1
    i32.add
    global.set 0
    local.get 0
    local.get 1
    i32.add))
