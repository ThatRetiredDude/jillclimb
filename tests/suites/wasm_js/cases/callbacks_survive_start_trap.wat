(module
  (import "m" "t" (table 1 funcref))
  (import "m" "f" (func $f (result i32)))
  (elem
    (i32.const 0) $f)
  (func $start
    unreachable)
  (start $start))
