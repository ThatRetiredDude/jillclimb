(module
  (type $a (array i8))
  (table $t 1 (ref null $a))
  (elem $e (ref $a)
    (array.new $a
      (i32.add
        (i32.const 255)
        (i32.const 18))
      (i32.const 2)))
  (func (export "read") (result i32)
    (table.init $t $e
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))
    (array.get_u $a
      (table.get $t
        (i32.const 0))
      (i32.const 0))))
