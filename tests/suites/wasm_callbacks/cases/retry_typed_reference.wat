(module
  (type $target (func (result i32)))
  (import "" "" (func $pick (result (ref $target))))
  (func (export "target") (type $target)
    i32.const 42)
  (export "pick" (func $pick)))
