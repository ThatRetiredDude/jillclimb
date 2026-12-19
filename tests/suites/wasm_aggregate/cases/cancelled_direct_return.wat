(module
  (type $a (array (mut i32)))
  (global $g (ref $a)
    i32.const 1
    array.new_default $a)
  (func (export "inc") (result i32)
    global.get $g
    i32.const 0
    global.get $g
    i32.const 0
    array.get $a
    i32.const 1
    i32.add
    array.set $a
    global.get $g
    i32.const 0
    array.get $a))
