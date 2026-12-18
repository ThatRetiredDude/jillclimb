(module
  (memory (export "first") 1)
  (memory (export "second") 1)
  (func (export "write")
    (i32.store8
      (i32.const 0)
      (i32.const 42))))
