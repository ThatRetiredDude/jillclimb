(module
  (import "m" "mem" (memory 1 2 shared))
  (func (export "add") (param i32) (result i32)
    atomic.fence
    local.get 0
    i32.const 1
    i32.atomic.rmw.add)
  (func (export "cas") (param i64 i64) (result i64)
    i32.const 0
    local.get 0
    local.get 1
    i64.atomic.rmw8.cmpxchg_u)
  (func (export "wait") (result i32)
    i32.const 0
    i32.const 0
    i64.const 0
    memory.atomic.wait32)
  (func (export "notify") (result i32)
    i32.const 0
    i32.const 1
    memory.atomic.notify)
  (func (export "grow") (result i32)
    i32.const 1
    memory.grow))
