(module
  (type $f (func))
  (import "m" "g" (global (ref null $f)))
  (import "m" "next" (func))
  (export "g" (global 0)))
