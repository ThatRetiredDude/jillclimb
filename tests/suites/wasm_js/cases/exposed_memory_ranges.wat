(module
  (memory $a (export "a") 1)
  (memory $b (export "b") 1)
  (data $d "XY")
  (func (export "copy")
    i32.const 65534
    i32.const 0
    i32.const 2
    memory.init $b $d
    i32.const 3
    i32.const 8
    i32.const 2
    memory.copy $b $a
    i32.const 4
    i32.const 3
    i32.const 2
    memory.copy $b $b
    i32.const 12
    i32.const 17
    i32.const 2
    memory.fill $a)
  (func (export "trap")
    i32.const 3
    i32.const 0x1234
    i32.store16 $a
    i32.const 65535
    v128.const i32x4 99 0 0 0
    v128.store8_lane $a 0
    unreachable))
