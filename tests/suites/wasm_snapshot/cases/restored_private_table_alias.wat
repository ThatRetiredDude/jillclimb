(module
  (table (export "t") 1 funcref)
  (table $private 1 funcref)
  (func (export "read") (result i32 i32)
    (ref.is_null
      (table.get 0
        (i32.const 0)))
    (ref.is_null
      (table.get $private
        (i32.const 0)))))
