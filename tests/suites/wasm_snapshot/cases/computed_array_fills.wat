(module
  (type $a (array i8))
  (type $m (array (mut i8)))
  (type $r (array i31ref))
  (type $s (struct (field i31ref)))
  (global $r (ref $r)
    (array.new $r
      (ref.i31
        (i32.add
          (i32.const 2147483647)
          (i32.mul
            (i32.const 2)
            (i32.const 4))))
      (i32.const 2)))
  (global $s (ref $s)
    (struct.new $s
      (ref.i31
        (i32.sub
          (i32.add
            (i32.const -1)
            (i32.const 1))
          (i32.const 1)))))
  (global $a (ref $a)
    (array.new $a
      (i32.add
        (i32.const 255)
        (i32.const 18))
      (i32.const 2)))
  (global $b (ref $a)
    (array.new_default $a
      (i32.add
        (i32.const 1)
        (i32.const 1))))
  (global $m (ref $m)
    (array.new_default $m
      (i32.add
        (i32.const 1)
        (i32.const 1))))
  (func (export "write")
    (array.set $m
      (global.get $m)
      (i32.const 1)
      (i32.const 99)))
  (func (export "read") (result i32 i32 i32 i32 i32)
    (i31.get_u
      (array.get $r
        (global.get $r)
        (i32.const 1)))
    (i31.get_s
      (struct.get $s 0
        (global.get $s)))
    (array.get_u $a
      (global.get $a)
      (i32.const 0))
    (array.get_u $a
      (global.get $b)
      (i32.const 0))
    (array.get_u $m
      (global.get $m)
      (i32.const 1))))
