(module
  (type $s (struct (field externref)))
  (global $a (mut (ref null $s))
    (ref.null $s))
  (global $b (mut (ref null $s))
    (ref.null $s))
  (func (export "seed")
    struct.new_default $s
    global.set $a
    struct.new_default $s
    global.set $b
    global.get $b
    extern.convert_any
    drop
    global.get $a
    extern.convert_any
    drop)
  (func (export "read") (result i32)
    global.get $b
    struct.get $s 0
    ref.is_null))
