(module
  (memory 1)
  (func (export "store")
    (local i32 i32 i32 i32)
    (i32.store
      (i32.const 65536)
      (i32.const 42))))
