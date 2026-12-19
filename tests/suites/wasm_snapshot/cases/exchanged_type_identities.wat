(module
  (type $first (func (result i32)))
  (type $wrong (func (result i64)))
  (type $alias (func (result i32)))
  (func $f (export "f") (type $wrong)
    i64.const 42)
  (func (export "test") (type $first)
    ref.func $f
    ref.cast (ref $alias)
    call_ref $alias))
