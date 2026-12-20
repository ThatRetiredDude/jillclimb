(module
  (import "app" "cb" (func $cb (param funcref funcref funcref funcref funcref)))
  (tag $tag)
  (func $trap
    unreachable)
  (func $divide (result i32)
    i32.const 1
    i32.const 0
    i32.div_s)
  (func (export "localTrap")
    call $trap)
  (func (export "localDivide") (result i32)
    call $divide)
  (func $exception
    throw $tag)
  (func $outer (export "outer") (result i32)
    i32.const 17)
  (func $inner (param f64) (result f64 funcref)
    local.get 0
    ref.func $nested)
  (func $nested (param i64) (result i64)
    local.get 0)
  (elem declare func $inner $nested $trap $exception $divide)
  (func (export "go")
    ref.func $inner
    ref.func $outer
    ref.func $trap
    ref.func $exception
    ref.func $divide
    call $cb)
  (func (export "get") (result funcref)
    ref.func $inner))
