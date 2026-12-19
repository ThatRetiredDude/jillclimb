(module
  (type $s
    (struct
      (field externref) (field anyref)))
  (global $one externref
    i32.const 1
    ref.i31
    extern.convert_any)
  (global $s (ref $s)
    i32.const 2
    ref.i31
    extern.convert_any
    global.get $one
    any.convert_extern
    struct.new $s)
  (func (export "read") (result i32)
    global.get $s
    struct.get $s 0
    any.convert_extern
    ref.cast (ref i31)
    i31.get_u
    global.get $s
    struct.get $s 1
    ref.cast (ref i31)
    i31.get_u
    i32.sub))
