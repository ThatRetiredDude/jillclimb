(module
  (import "m" "a" (global i32))
  (import "m" "b" (memory 1))
  (import "m" "c" (table 1 funcref))
  (import "m" "d" (memory 1)))
