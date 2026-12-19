(module
  (import "" "" (func $f (result i32)))
  (global $g (export "g") (mut i32)
    (i32.const 0))
  (func $init
    (global.set $g
      (call $f)))
  (start $init))
