(module
  (type $base (sub (func)))
  (type $sub (sub $base (func)))
  (import "" "" (func $f (param i32) (result i32)))
  (func (export "nested") (param (ref $base)))
  (func (export "target") (type $sub))
  (export "f" (func $f)))
