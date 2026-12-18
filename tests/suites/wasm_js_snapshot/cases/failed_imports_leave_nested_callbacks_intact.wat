(module
  (import "js" "f" (func $f (param i32) (result i32)))
  (import "js" "g" (global $g i32))
  (func (export "read") (result i32)
    (call $f
      (global.get $g))))
