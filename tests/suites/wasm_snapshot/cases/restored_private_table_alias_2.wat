(module
  (import "" "t" (table 1 funcref))
  (func $g (export "set")
    (table.set 0
      (i32.const 0)
      (ref.func $g))))
