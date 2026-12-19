(module
  (tag (export "a"))
  (tag (export "b"))
  (global (export "g") (mut i32)
    (i32.const 1))
  (func)
  (func $start
    i32.const 99
    global.set 0)
  (start $start))
