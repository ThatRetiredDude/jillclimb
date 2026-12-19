(module
  (type $a (array (mut i32)))
  (global $dst (ref $a)
    i32.const 2
    array.new_default $a)
  (global $src (ref $a)
    i32.const 47
    i32.const 2
    array.new $a)
  (func (export "new")
    i32.const 2
    array.new_default $a
    drop)
  (func (export "copy")
    global.get $dst
    i32.const 0
    global.get $src
    i32.const 0
    i32.const 2
    array.copy $a $a)
  (func (export "get") (result i32)
    global.get $dst
    i32.const 0
    array.get $a))
