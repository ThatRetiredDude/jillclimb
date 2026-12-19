(module
  (import "m" "a" (global externref))
  (import "m" "b" (global externref))
  (export "a" (global 0))
  (export "b" (global 1)))
