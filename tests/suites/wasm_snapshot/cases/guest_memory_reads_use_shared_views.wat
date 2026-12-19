(module
  (memory 1 1 shared)
  (memory 0)
  (memory 0)
  (memory 0)
  (memory 0)
  (data
    (i32.const 0) "*")
  (func (export "word") (result i32)
    i32.const 0
    i32.load)
  (func (export "lane") (result i32)
    i32.const 0
    v128.const i32x4 0 0 0 0
    v128.load8_lane 3
    i8x16.extract_lane_u 3)
  (func (export "atomic") (result i32)
    i32.const 0
    i32.atomic.load))
