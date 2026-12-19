(module
  (table (export "t") 7 externref)
  (table 0 funcref)
  (table 0 funcref)
  (table 0 funcref)
  (table 0 funcref)
  (func (export "get") (result externref)
    i32.const 0
    table.get)
  (func (export "size") (result i32)
    table.size))
