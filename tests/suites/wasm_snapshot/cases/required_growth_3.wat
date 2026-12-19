(module
  (import "" "twice" (memory 0))
  (data $d
    (i32.const 65536) "*")
  (func (export "use") (result i32)
    (memory.init $d
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))
    (i32.load8_u
      (i32.const 0))))
