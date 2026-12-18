(module
  (import "wasm:js-string" "length" (func (param externref) (result i32)))
  (import "strings" "a" (global externref)))
