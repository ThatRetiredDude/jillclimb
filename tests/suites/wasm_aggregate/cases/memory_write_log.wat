(module
  (memory $a (export "a") 1)
  (memory $b (export "b") 1)
  (data
    (i32.const 5) "abc")
  (func (export "copy")
    (memory.copy $b $a
      (i32.const 8)
      (i32.const 5)
      (i32.const 3))
    (memory.copy $b $b
      (i32.const 9)
      (i32.const 8)
      (i32.const 3)))
  (func (export "writes")
    (i32.store8 $a
      (i32.const 3)
      (i32.const 1))
    (memory.fill $a
      (i32.const 7)
      (i32.const 2)
      (i32.const 2))
    (i32.store $a
      (i32.const 65535)
      (i32.const 0))))
