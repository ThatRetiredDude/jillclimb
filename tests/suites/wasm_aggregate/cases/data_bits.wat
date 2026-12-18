(module
  (type $a (array f32))
  (type $b (array (mut f64)))
  (data $bytes "\01\00\80\7f\fe\00\00\00\00\00\f0\ff")
  (func (export "read") (result f32 f64)
    (local $dest (ref null $b))
    (array.get $a
      (array.new_data $a $bytes
        (i32.const 0)
        (i32.const 1))
      (i32.const 0))
    (local.set $dest
      (array.new_default $b
        (i32.const 1)))
    (array.init_data $b $bytes
      (local.get $dest)
      (i32.const 0)
      (i32.const 4)
      (i32.const 1))
    (array.get $b
      (local.get $dest)
      (i32.const 0))))
