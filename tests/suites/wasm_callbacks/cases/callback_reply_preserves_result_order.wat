(module
  (import "" "" (func $pair (result i32 i32)))
  (func (export "diff") (result i32)
    call $pair
    i32.sub))
