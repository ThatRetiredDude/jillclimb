(module
  (tag (export "t") (param i32))
  (global $g (export "g") (mut i32)
    (i32.const 0))
  (func (export "sum") (param i32 i32) (result i32)
    local.get 0
    local.get 1
    i32.add)
  (func (export "add") (param i32)
    global.get $g
    local.get 0
    i32.add
    global.set $g))
