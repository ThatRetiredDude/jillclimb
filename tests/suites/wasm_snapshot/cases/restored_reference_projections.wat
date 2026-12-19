(module
  (global anyref
    (ref.i31
      (i32.const 7)))
  (global anyref
    (ref.i31
      (i32.const 99)))
  (global externref
    (extern.convert_any
      (global.get 0)))
  (global externref
    (extern.convert_any
      (global.get 1)))
  (global anyref
    (any.convert_extern
      (global.get 2)))
  (global externref
    (extern.convert_any
      (ref.null any)))
  (global anyref
    (any.convert_extern
      (extern.convert_any
        (global.get 0))))
  (func (export "read") (result i32)
    (i31.get_u
      (ref.cast (ref i31)
        (global.get 4)))))
