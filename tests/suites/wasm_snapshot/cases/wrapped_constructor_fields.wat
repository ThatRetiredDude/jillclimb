(module
  (type $leaf (struct (field i32)))
  (type $pair (array i32))
  (type $box (struct (field (ref $leaf))))
  (global $g externref
    (extern.convert_any
      (struct.new $leaf
        (i32.const 7))))
  (global $a externref
    (extern.convert_any
      (array.new $pair
        (i32.const 8)
        (i32.const 1))))
  (table 1 externref)
  (elem $e externref
    (extern.convert_any
      (struct.new $box
        (struct.new_default $leaf))))
  (func (export "read") (result i32 i32 i32)
    global.get $g
    any.convert_extern
    ref.cast (ref $leaf)
    struct.get $leaf 0
    global.get $a
    any.convert_extern
    ref.cast (ref $pair)
    i32.const 0
    array.get $pair
    (table.init $e
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))
    i32.const 0
    table.get
    any.convert_extern
    ref.cast (ref $box)
    struct.get $box 0
    struct.get $leaf 0))
