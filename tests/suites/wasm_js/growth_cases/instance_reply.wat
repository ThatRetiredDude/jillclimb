(module
  (import "env" "start" (func $start))
  (func (export "read") (result i32)
    i32.const 42)
  (start $start))
