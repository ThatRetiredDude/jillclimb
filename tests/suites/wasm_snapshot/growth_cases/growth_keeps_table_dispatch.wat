(module
  (type $f (func (result i32)))
  (func $left (result i32)
    i32.const 42)
  (func $right (result i32)
    i32.const 93)
  (table (export "t") 2 funcref)
  (elem
    (i32.const 0) $left $right)
  (func (export "read") (result i32)
    i32.const 0
    call_indirect (type $f)))
