(module
  (global $g (export "g") (mut externref)
    (ref.null extern))
  (func (export "read") (result i32)
    (i31.get_s
      (ref.cast (ref i31)
        (any.convert_extern
          (global.get $g))))))
