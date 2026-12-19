(module
  (import "" "" (func $host))
  (export "host" (func $host))
  (global (export "g") (mut i32)
    (i32.const 1))
  (func (export "write")
    call $host
    i32.const 99
    global.set 0))
