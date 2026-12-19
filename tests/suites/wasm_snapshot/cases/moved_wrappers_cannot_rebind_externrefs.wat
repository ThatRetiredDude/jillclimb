(module
  (global $g (mut externref)
    (ref.null extern))
  (func (export "save")
    (global.set $g
      (extern.convert_any
        (ref.i31
          (i32.const -1)))))
  (func (export "load") (result i32)
    (i31.get_s
      (ref.cast (ref i31)
        (any.convert_extern
          (global.get $g))))))
