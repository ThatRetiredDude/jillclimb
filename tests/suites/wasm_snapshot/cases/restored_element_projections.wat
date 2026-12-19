(module
  (table 1 externref)
  (global $g anyref
    (ref.i31
      (i32.const 99)))
  (elem $e externref
    (extern.convert_any
      (ref.i31
        (i32.sub
          (i32.const 9)
          (i32.const 2))))
    (extern.convert_any
      (global.get $g))
    (extern.convert_any
      (ref.null any)))
  (func (export "read") (result i32)
    (table.init $e
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))
    (i31.get_u
      (ref.cast (ref i31)
        (any.convert_extern
          (table.get
            (i32.const 0)))))))
