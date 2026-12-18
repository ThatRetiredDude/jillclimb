(module
  (type $base (sub (struct (field i32))))
  (type $child (sub $base (struct (field i32))))
  (type $array (array i32))
  (import "env" "call" (func))
  (func (export "f") (param i32) (result i32)
    i32.const 0
    array.new_fixed $array 1
    drop
    local.get 0)
  (global i32
    (i32.const 0))
  (tag (param i32))
  (table 1 funcref)
  (elem
    (i32.const 0) func 0)
  (memory 0 1)
  (data "x"))
