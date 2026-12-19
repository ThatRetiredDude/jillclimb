(module
  (type (struct))
  (type $unit (func))
  (import "m" "f" (func $f (param (ref $unit))))
  (import "m" "g" (global $g (mut (ref $unit))))
  (export "f" (func $f))
  (export "g" (global $g)))
