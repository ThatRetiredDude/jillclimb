(module
  (import "m" "retain" (func $retain (param funcref)))
  (table (export "t") 1 externref)
  (func $get (export "get") (param i32) (result externref)
    local.get 0
    table.get 0)
  (func $start
    ref.func $get
    call $retain
    unreachable)
  (start $start))
