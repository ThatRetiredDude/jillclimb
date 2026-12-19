(module
  (import "a" "b" (func $target (result i32)))
  (func (export "call") (result i32)
    call $target))
