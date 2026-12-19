(module
  (type $array (array (mut funcref)))
  (table 1 funcref)
  (elem $live funcref
    (ref.null func)
    (ref.func 0)
    (ref.null func))
  (func (export "test") (result i32)
    (table.init $live
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))
    (ref.is_null
      (table.get
        (i32.const 0))))
  (func (export "array") (result i32)
    (local $a (ref null $array))
    (local.set $a
      (array.new_elem $array $live
        (i32.const 2)
        (i32.const 1)))
    (array.init_elem $array $live
      (local.get $a)
      (i32.const 0)
      (i32.const 1)
      (i32.const 1))
    (ref.is_null
      (array.get $array
        (local.get $a)
        (i32.const 0)))))
