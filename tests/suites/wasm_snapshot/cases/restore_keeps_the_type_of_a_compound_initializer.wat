(module
  (type $s (struct (field i32)))
  (type $t (struct (field (mut i32))))
  (global $g structref
    (struct.new $s
      (i32.add
        (i32.const 20)
        (i32.const 22))))
  (type $v (array (mut i32)))
  (global arrayref
    (array.new_fixed $v 1
      (i32.add
        (i32.const 1)
        (i32.const 2))))
  (global eqref
    (array.new_fixed $v 1
      (i32.add
        (i32.const 1)
        (i32.const 3))))
  (func (export "read") (result i32)
    (ref.test (ref $s)
      (global.get $g))))
