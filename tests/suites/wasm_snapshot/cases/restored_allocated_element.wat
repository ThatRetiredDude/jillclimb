(module
  (type $s (struct (field funcref)))
  (table 1 (ref null $s))
  (elem $live (ref $s)
    (struct.new $s
      (ref.null func)))
  (func (export "read") (result i32)
    (table.init $live
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))
    (ref.is_null
      (struct.get $s 0
        (table.get
          (i32.const 0))))))
