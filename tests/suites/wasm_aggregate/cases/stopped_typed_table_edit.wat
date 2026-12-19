(module
  (type $s (struct (field i32)))
  (table (export "t") 1 2 (ref null $s))
  (table 0 funcref)
  (table 0 funcref)
  (table 0 funcref)
  (table 0 funcref)
  (func (export "make") (result (ref $s))
    i32.const 42
    struct.new $s)
  (func (export "get") (result i32)
    i32.const 0
    table.get 0
    struct.get $s 0))
