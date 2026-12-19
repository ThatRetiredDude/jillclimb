(module
  (func $private (result i32)
    i32.const 99)
  (func $public (export "f") (result i32)
    call $private
    drop
    i32.const 0
    call_indirect (result i32))
  (func $target (result i32)
    i32.const 7)
  (table (export "table") 1 funcref)
  (elem
    (i32.const 0) $target))
