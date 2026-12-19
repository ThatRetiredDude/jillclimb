(module
  (type $s (struct))
  (global $g (export "g") (mut externref)
    (ref.null extern))
  (func (export "save")
    (drop
      (extern.convert_any
        (struct.new $s)))
    (global.set $g
      (extern.convert_any
        (ref.i31
          (i32.const 23)))))
  (func (export "round") (result externref)
    (extern.convert_any
      (any.convert_extern
        (global.get $g)))))
