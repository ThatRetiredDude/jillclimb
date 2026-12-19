(module
  (import "" "m" (memory 1))
  (func (export "set")
    (i32.store
      (i32.const 0)
      (i32.const 17))))
