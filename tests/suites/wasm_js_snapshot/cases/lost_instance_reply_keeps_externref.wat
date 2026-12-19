(module
  (import "js" "x" (global $x externref))
  (import "js" "table" (table 1 externref))
  (elem
    (i32.const 0) externref
    (global.get $x)))
