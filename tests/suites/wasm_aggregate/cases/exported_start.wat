(module
  (global (export "g") (mut i32)
    (i32.const 1))
  (func (export "start")
    i32.const 99
    global.set 0))
