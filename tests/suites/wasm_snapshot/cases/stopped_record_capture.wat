(module
  (tag (export "t") (param i32 i32))
  (type $a (array (mut i32)))
  (func (export "new")
    i32.const 2
    array.new_default $a
    drop))
