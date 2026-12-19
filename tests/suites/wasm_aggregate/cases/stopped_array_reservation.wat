(module
  (type $a (array (mut i32)))
  (global $old (ref $a)
    i32.const 117
    array.new_default $a)
  (func (export "read") (result i32)
    global.get $old
    i32.const 0
    array.get $a)
  (func (export "attempt") (result i32)
    i32.const 200
    array.new_default $a
    drop
    global.get $old
    i32.const 0
    i32.const 47
    array.set $a
    global.get $old
    i32.const 0
    array.get $a))
