(module
  (global $permit i32
    (i32.const 0))
  (global $mask i32
    (global.get $permit))
  (global i64
    (i64.const -1))
  (global f32
    (f32.const -0))
  (global f64
    (f64.const nan:0x42))
  (global v128
    (v128.const i64x2 0 1))
  (global funcref
    (ref.func $read))
  (global funcref
    (ref.null func))
  (global $gate i32
    (i32.mul
      (i32.const -2147483648)
      (i32.const 2)))
  (global i64
    (i64.sub
      (i64.const 1)
      (i64.const 2)))
  (global i31ref
    (ref.i31
      (i32.const -1)))
  (global i31ref
    (ref.i31
      (global.get $permit)))
  (global $computed (ref i31)
    (ref.i31
      (i32.sub
        (global.get $permit)
        (i32.const -2147483648))))
  (global $nested i32
    (i32.sub
      (global.get $permit)
      (i32.mul
        (i32.const -2147483648)
        (i32.const 2))))
  (global i64
    (i64.sub
      (i64.add
        (i64.const 1)
        (i64.const 2))
      (i64.mul
        (i64.const 2)
        (i64.const 4))))
  (global anyref
    (ref.i31
      (i32.add
        (global.get $permit)
        (i32.mul
          (i32.const 1073741824)
          (i32.const 2)))))
  (global eqref
    (ref.i31
      (i32.sub
        (global.get $permit)
        (i32.const 1))))
  (global $immediate anyref
    (any.convert_extern
      (extern.convert_any
        (ref.i31
          (i32.add
            (global.get $permit)
            (i32.const -2147483648))))))
  (global externref
    (extern.convert_any
      (ref.i31
        (global.get $permit))))
  (global externref
    (extern.convert_any
      (ref.i31
        (i32.const -1))))
  (global $live (mut i32)
    (i32.const 0))
  (func $read (export "read") (result i32)
    (global.set $live
      (i32.const 42))
    (if (result i32)
      (i32.or
        (i32.or
          (global.get $gate)
          (global.get $nested))
        (i32.or
          (i31.get_s
            (global.get $computed))
          (i32.or
            (i31.get_u
              (ref.cast (ref i31)
                (global.get $immediate)))
            (global.get $mask))))
      (then
        (i32.const 99))
      (else
        (i32.const 7)))))
