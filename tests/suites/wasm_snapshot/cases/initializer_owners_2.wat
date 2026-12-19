(module
  (type $s (struct (field i32)))
  (type $box (struct (field eqref)))
  (global eqref
    (struct.new_default $s))
  (global $box (ref $box)
    (struct.new $box
      (struct.new $s
        (i32.const 123))))
  (func (export "read") (result i32)
    (ref.test (ref $s)
      (struct.get $box 0
        (global.get $box)))))
