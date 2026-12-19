(module
  (import "m" "table" (table 1 funcref))
  (import "m" "token" (global $token externref))
  (import "m" "tag" (tag $tag (param externref)))
  (import "m" "trap" (global $trap i32))
  (import "m" "check" (func $check (param externref) (result i32)))
  (func $reader (result i32)
    global.get $token
    call $check)
  (elem
    (i32.const 0) $reader)
  (func $start
    global.get $trap
    if
      unreachable
    end
    global.get $token
    throw $tag)
  (start $start))
