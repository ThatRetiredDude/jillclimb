(module
  (memory 1 2 shared)
  (func (result i64)
    atomic.fence
    i32.const 0
    i64.const 2
    i64.atomic.rmw16.add_u))
