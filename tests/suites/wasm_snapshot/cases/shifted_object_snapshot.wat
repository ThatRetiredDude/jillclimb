(module
  (type $x
    (struct
      (field i32) (field i32)))
  (global $x (ref $x)
    (struct.new $x
      (i32.const 7)
      (i32.const 8)))
  (func (export "seed")
    (drop
      (struct.new $x
        (i32.const 9)
        (i32.const 9))))
  (func (export "read") (result i32)
    (struct.get $x 0
      (global.get $x))))
