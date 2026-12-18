(module
  (type $s (struct (field i8)))
  (type $a (array i16))
  (memory 1)
  (data
    (i32.const 0) "\80")
  (func (export "read") (result i32 i32 i32 i32)
    (struct.get_s $s 0
      (struct.new $s
        (i32.const 255)))
    (array.get_u $a
      (array.new $a
        (i32.const -1)
        (i32.const 1))
      (i32.const 0))
    (i16x8.extract_lane_s 0
      (v128.load8x8_s
        (i32.const 0)))
    (i16x8.extract_lane_u 0
      (v128.load8x8_u
        (i32.const 0)))))
