(module
  (global (import "" "v") externref)
  (func (result externref)
    i32.const 8
    i32.const 42
    global.get 0
    br_on_non_null 0
    unreachable))
