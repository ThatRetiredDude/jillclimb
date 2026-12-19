(module
  (table (export "empty") 0 funcref)
  (table (export "full") 1 funcref)
  (table (export "larger") 2 funcref)
  (global (export "zero") i32
    (i32.const 0))
  (global (export "one") i32
    (i32.const 1)))
