(module
  (func (export "f") (result i32)
    i32.const 42)
  (global (export "g") (mut i32)
    (i32.const 0))
  (memory (export "m") 1)
  (table (export "t") 1 funcref)
  (tag (export "e")))
