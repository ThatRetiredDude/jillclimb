(module
  (import "wasm:js-string" "charCodeAt" (func $code (param externref i32) (result i32)))
  (func (export "code") (param externref i32) (result i32)
    (call $code
      (local.get 0)
      (local.get 1))))
