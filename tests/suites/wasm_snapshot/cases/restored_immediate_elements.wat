(module
  (table 1 anyref)
  (elem $live anyref
    (ref.i31
      (i32.sub
        (i32.add
          (i32.const -2147483648)
          (i32.const 2))
        (i32.const 2))))
  (func (export "drop")
    (elem.drop $live))
  (func (export "read") (result i32)
    (table.init $live
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))
    (i31.get_u
      (ref.cast (ref i31)
        (table.get
          (i32.const 0))))))
