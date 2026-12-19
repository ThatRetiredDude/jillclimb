(module
  (memory (export "m") 0 1 shared)
  (global (export "g") i32
    (i32.const 0))
  (table (export "t") 0 funcref))
