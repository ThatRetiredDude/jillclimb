(module
  (import "" "g" (global (mut i32)))
  (import "" "t" (tag))
  (func $start
    i32.const 99
    global.set 0)
  (start $start))
