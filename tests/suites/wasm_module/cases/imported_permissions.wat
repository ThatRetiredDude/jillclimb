(module
  (import "m" "read" (global i32))
  (import "m" "write" (global (mut i32)))
  (import "m" "c" (global i32))
  (import "m" "d" (global i32))
  (func
    i32.const 1
    global.set 0))
