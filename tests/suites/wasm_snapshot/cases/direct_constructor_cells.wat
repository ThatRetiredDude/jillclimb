(module
  (type $s
    (struct
      (field i8) (field (mut i32)) (field i16)))
  (type $a (array i8))
  (global $s (ref $s)
    (struct.new $s
      (i32.const 273)
      (i32.const 7)
      (i32.const -1)))
  (global $a (ref $a)
    (array.new_fixed $a 3
      (i32.const 21)
      (i32.const 22)
      (i32.const 23)))
  (global (ref $a)
    (array.new_fixed $a 2
      (i32.add
        (i32.const 8)
        (i32.const 10))
      (i32.const 1)))
  (func (export "write")
    (struct.set $s 1
      (global.get $s)
      (i32.const 101)))
  (func (export "read") (result i32 i32 i32 i32)
    (struct.get_u $s 0
      (global.get $s))
    (struct.get $s 1
      (global.get $s))
    (struct.get_u $s 2
      (global.get $s))
    (array.get_u $a
      (global.get $a)
      (i32.const 1))))
