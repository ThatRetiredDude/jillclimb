(module
  (table (export "small") 0 funcref)
  (table (export "large") 1 funcref)
  (global (export "zero") i32
    (i32.const 0))
  (global (export "one") i32
    (i32.const 1)))
