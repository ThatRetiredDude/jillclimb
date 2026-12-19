(module
  (memory (export "m") 1 2)
  (func (export "set")
    (i32.store8
      (i32.const 131071)
      (i32.const 7))))
