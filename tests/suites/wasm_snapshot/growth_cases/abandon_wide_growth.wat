(module
  (memory (export "m") i64 1)
  (data
    (i64.const 0) "A")
  (table (export "t") i64 1 funcref)
  (func $f)
  (elem
    (i64.const 0) $f))
