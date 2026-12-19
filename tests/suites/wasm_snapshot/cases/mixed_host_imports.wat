(module
  (import "" "g" (global i32))
  (import "" "f" (func $f (param i32)))
  (func $start
    global.get 0
    call $f)
  (start $start))
