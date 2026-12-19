(module
  (import "" "empty" (table 0 funcref))
  (elem $e
    (i32.const 0) func $f)
  (func $f (result i32)
    i32.const 42)
  (func (export "use") (result i32)
    (table.init $e
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))
    (call_indirect (result i32)
      (i32.const 0))))
