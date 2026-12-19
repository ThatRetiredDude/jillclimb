(module
  (type $a (array i16))
  (data $bytes "\ff\35\12\ff")
  (func (export "read") (result i32)
    (array.get_u $a
      (array.new_data $a $bytes
        (i32.const 1)
        (i32.const 1))
      (i32.const 0)))
  (func (export "len") (param i32 i32) (result i32)
    (array.len
      (array.new_data $a $bytes
        (local.get 0)
        (local.get 1)))))
