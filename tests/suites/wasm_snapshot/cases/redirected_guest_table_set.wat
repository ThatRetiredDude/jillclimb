(module
  (table $x (export "x") 1 externref)
  (table (export "b") 1 funcref)
  (table 1 externref)
  (table 1 externref)
  (table 1 externref)
  (func (export "write") (param externref)
    (table.set $x
      (i32.const 0)
      (local.get 0))))
