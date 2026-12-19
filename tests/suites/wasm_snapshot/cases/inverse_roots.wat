(module
  (type $s (struct))
  (global $a anyref
    (any.convert_extern
      (extern.convert_any
        (struct.new $s))))
  (global $b anyref
    (any.convert_extern
      (extern.convert_any
        (any.convert_extern
          (extern.convert_any
            (struct.new $s))))))
  (global externref
    (extern.convert_any
      (struct.new $s)))
  (elem externref
    (extern.convert_any
      (struct.new $s)))
  (elem anyref
    (any.convert_extern
      (extern.convert_any
        (struct.new $s))))
  (func (export "same") (result i32)
    (ref.eq
      (ref.cast (ref eq)
        (global.get $a))
      (ref.cast (ref eq)
        (global.get $b)))))
