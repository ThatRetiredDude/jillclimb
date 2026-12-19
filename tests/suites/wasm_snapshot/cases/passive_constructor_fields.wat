(module
  (type $s
    (struct
      (field i32) (field (mut i32))))
  (global (ref $s)
    (struct.new_default $s))
  (table 0 eqref
    (struct.new_default $s))
  (table $t 1 (ref null $s))
  (elem $e (ref $s)
    (struct.new_default $s))
  (func (export "read") (result i32 i32)
    (table.init $t $e
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))
    (struct.get $s 0
      (table.get $t
        (i32.const 0)))
    (struct.get $s 1
      (table.get $t
        (i32.const 0))))
  (func (export "write")
    (struct.set $s 1
      (table.get $t
        (i32.const 0))
      (i32.const 7))))
