(module
  (memory (export "mem") i64 0)
  (func (export "grow") (param i64) (result i64)
    local.get 0
    memory.grow))
