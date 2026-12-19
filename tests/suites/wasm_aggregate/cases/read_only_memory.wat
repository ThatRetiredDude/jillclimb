(module
  (memory (export "m") 1 1 shared)
  (data
    (i32.const 0) "*")
  (func (export "scalar") (result i32)
    (i32.load
      (i32.const 0)))
  (func (export "atomic") (result i32)
    (i32.atomic.load
      (i32.const 0)))
  (func (export "lane") (result i32)
    (i8x16.extract_lane_u 3
      (v128.load8_lane 3
        (i32.const 0)
        (v128.const i32x4 0 0 0 0))))
  (func (export "write")
    (i32.store
      (i32.const 0)
      (i32.const 9))))
