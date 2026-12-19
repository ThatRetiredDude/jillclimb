(module
  (import "" "g" (global $g funcref))
  (table 1 funcref)
  (func (export "f") (result i32)
    i32.const 99)
  (func (export "call") (result i32)
    (table.set
      (i32.const 0)
      (global.get $g))
    (call_indirect (result i32)
      (i32.const 0))))
