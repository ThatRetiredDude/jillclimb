(module
  (global (export "g") (mut i32)
    (i32.const 1))
  (func)
  (func)
  (func)
  (func (export "set")
    i32.const 99
    global.set 0))
