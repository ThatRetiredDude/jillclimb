(module
  (type $pair
    (struct
      (field (mut i32)) (field f32)))
  (type $vec (array i8))
  (memory 1 2)
  (data
    (i32.const 0) "a")
  (table 1 funcref)
  (elem
    (i32.const 0) func 0)
  (tag (param i32))
  (func (export "f") (param i32) (result i32)
    (local i32)
    local.get 0
    if (result i32)
      struct.new_default $pair
      struct.get $pair 0
    else
      i32.const 0
      array.new_default $vec
      array.len
    end))
