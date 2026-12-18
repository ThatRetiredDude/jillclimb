(module
  (import "app" "call" (func $callback (result i32)))
  (func (export "call") (result i32)
    call $callback))
