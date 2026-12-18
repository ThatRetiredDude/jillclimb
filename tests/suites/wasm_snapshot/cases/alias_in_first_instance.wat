(module
  (import "app" "one" (func $one (param i32) (result i32)))
  (import "app" "two" (func $two (param i32) (result i32)))
  (export "one" (func $one))
  (export "two" (func $two)))
