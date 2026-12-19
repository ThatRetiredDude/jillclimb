(module
  (table $a 128 129 funcref)
  (table $b (export "b") 0 1 funcref)
  (func (export "sizes") (result i32 i32)
    table.size $a
    table.size $b))
