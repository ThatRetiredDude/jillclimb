(module
  (type $s
    (struct
      (field i32) (field (mut i32))))
  (type $a (array i32))
  (global $s (ref $s)
    (struct.new_default $s))
  (global $a (ref $a)
    (array.new_default $a
      (i32.const 1)))
  (type $p (array i8))
  (global (ref $p)
    (array.new $p
      (i32.const 273)
      (i32.const 1)))
  (global (ref $p)
    (array.new $p
      (i32.const 273)
      (i32.const 0)))
  (func (export "update")
    (struct.set $s 1
      (global.get $s)
      (i32.const 7)))
  (func (export "read") (result i32)
    (i32.add
      (struct.get $s 1
        (global.get $s))
      (i32.or
        (struct.get $s 0
          (global.get $s))
        (array.get $a
          (global.get $a)
          (i32.const 0))))))
