(module
  (memory $m (export "source") 2)
  (memory $n (export "target") 1)
  (data (memory $m)
    (i32.const 0) "*")
  (table $a 97 funcref)
  (table $b 1 funcref)
  (func $f)
  (elem (table $a)
    (i32.const 0) func $f)
  (func (export "memory")
    (memory.copy $n $m
      (i32.const 0)
      (i32.const 0)
      (i32.const 1)))
  (func (export "table") (result i32)
    (table.copy $b $a
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))
    (ref.is_null
      (table.get $b
        (i32.const 0)))))
