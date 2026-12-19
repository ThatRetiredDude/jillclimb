(module
  (type $unit (func))
  (func $unit (type $unit))
  (func (export "f") (param (ref $unit)))
  (global (export "g") (mut (ref $unit))
    (ref.func $unit))
  (table (export "t") i64 0 funcref))
