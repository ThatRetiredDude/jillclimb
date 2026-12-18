(module
  (type $s
    (struct
      (field i8) (field i16)))
  (type $short (struct (field i8)))
  (func (export "seed")
    (drop
      (struct.new $s
        (i32.const 200)
        (i32.const 50000)))))
