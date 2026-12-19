(module
  (import "m" "t" (table 2 externref))
  (import "m" "value" (global $value externref))
  (import "m" "index" (global $index i32))
  (func $start
    (table.set
      (global.get $index)
      (global.get $value))
    unreachable)
  (start $start))
