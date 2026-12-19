(module
  (import "" "t" (table 1 funcref))
  (func $start
    (drop
      (table.grow
        (ref.null func)
        (i32.const 3))))
  (start $start))
