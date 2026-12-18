(module
  (type $unit (func))
  (import "" "a" (global (ref $unit)))
  (import "" "b" (global (ref $unit)))
  (export "g" (global 1)))
