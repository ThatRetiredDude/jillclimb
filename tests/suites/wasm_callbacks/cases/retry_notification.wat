(module
  (memory 1 1 shared)
  (func (export "notify") (param i32) (result i32)
    i32.const 0
    local.get 0
    memory.atomic.notify))
