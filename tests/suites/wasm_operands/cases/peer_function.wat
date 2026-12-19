(module
  (type $get (func (result i32)))
  (func (type $get)
    (i32.const 99))
  (elem declare func 0)
  (table 1 funcref)
  (func (export "run") (param funcref) (result i32)
    (table.set
      (i32.const 0)
      (local.get 0))
    (call_indirect (type $get)
      (i32.const 0))))
