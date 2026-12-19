(module
  (import "" "g" (global i32))
  (global i32
    (i32.mul
      (i32.add
        (global.get 0)
        (i32.const 1))
      (i32.const 3)))
  (elem anyref
    (ref.i31
      (i32.mul
        (i32.add
          (global.get 0)
          (i32.const 1))
        (i32.const 3)))))
