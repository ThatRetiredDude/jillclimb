(module
  (global $calls (mut i64)
    (i64.const 0))
  (func (export "next") (result i64)
    global.get $calls
    i64.const 1
    i64.add
    global.set $calls
    global.get $calls))
