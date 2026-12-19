(module
  (import "js" "f" (func $f (result i32)))
  (import "js" "table" (table 1 funcref))
  (func $read (result i32)
    call $f)
  (elem
    (i32.const 0) $read))
