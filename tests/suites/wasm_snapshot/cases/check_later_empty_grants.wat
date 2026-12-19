(module
  (memory (export "full") 1)
  (memory (export "empty") 0)
  (global (export "a") i32
    (i32.const 0))
  (global (export "b") i32
    (i32.const 1))
  (global (export "c") i32
    (i32.const 2)))
