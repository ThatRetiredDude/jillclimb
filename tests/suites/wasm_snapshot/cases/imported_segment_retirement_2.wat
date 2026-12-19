(module
  (import "" "m" (memory 0))
  (import "" "t" (table 0 funcref))
  (data $d
    (i32.const 0) "c")
  (elem $e
    (i32.const 0) func $f)
  (func $f)
  (func (export "data")
    (memory.init $d
      (i32.const 0)
      (i32.const 0)
      (i32.const 1)))
  (func (export "elem")
    (table.init $e
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))))
