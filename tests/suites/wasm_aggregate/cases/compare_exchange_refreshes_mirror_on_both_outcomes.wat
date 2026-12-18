(module
  (memory (export "memory") 1 1 shared)
  (func (export "compare") (param i64 i64) (result i64)
    i32.const 8
    local.get 0
    local.get 1
    i64.atomic.rmw8.cmpxchg_u))
