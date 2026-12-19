(module
  (import "" "" (func $wide (param i32) (result i32 i32 i32 i32 i32 i32 i32 i32)))
  (export "wide" (func $wide))
  (func (export "caller") (param i32) (result i32 i32 i32 i32 i32 i32 i32 i32)
    local.get 0
    call $wide))
