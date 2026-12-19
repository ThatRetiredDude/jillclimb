(module
  (memory (export "m") 1 2)
  (data
    (i32.const 0) "A")
  (table (export "t") 1 2 funcref)
  (func $f)
  (elem
    (i32.const 0) $f))
