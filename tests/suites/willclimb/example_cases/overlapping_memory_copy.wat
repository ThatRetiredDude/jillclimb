(module
  (memory (export "mem") i64 1)
  (data
    (i64.const 0) "abcdef")
  (func (export "copy") (param i64 i64 i64)
    local.get 0
    local.get 1
    local.get 2
    memory.copy))
