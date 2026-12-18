(module
  (global (mut i32)
    (i32.const 0))
  (func (export "write") (param i32)
    local.get 0
    global.set 0
    unreachable)
  (func (export "read") (result i32)
    global.get 0))
