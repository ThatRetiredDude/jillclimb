(module
  (type $leaf (struct (field i32)))
  (type $scalar (array i8))
  (type $box (struct (field externref externref externref)))
  (type $outer (struct (field i32 (ref $leaf))))
  ;; This literal feeds the parent, not the next default constructor.
  (global (ref $outer)
    (struct.new $outer
      (i32.const 23)
      (struct.new_default $leaf)))
  (global $g externref
    (extern.convert_any
      (struct.new $box
        (extern.convert_any
          (struct.new_default $leaf))
        (extern.convert_any
          (struct.new $leaf
            (i32.const 917)))
        (extern.convert_any
          (array.new_fixed $scalar 1
            (i32.const 257))))))
  (func (export "read") (result i32 i32 i32)
    global.get $g
    any.convert_extern
    ref.cast (ref $box)
    struct.get $box 0
    any.convert_extern
    ref.cast (ref $leaf)
    struct.get $leaf 0
    global.get $g
    any.convert_extern
    ref.cast (ref $box)
    struct.get $box 1
    any.convert_extern
    ref.cast (ref $leaf)
    struct.get $leaf 0
    global.get $g
    any.convert_extern
    ref.cast (ref $box)
    struct.get $box 2
    any.convert_extern
    ref.cast (ref $scalar)
    i32.const 0
    array.get_u $scalar))
