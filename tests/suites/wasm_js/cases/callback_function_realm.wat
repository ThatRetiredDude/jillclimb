(module
  (import "app" "cb" (func $cb (param funcref funcref funcref funcref)))
  (tag $tag)
  (func $trap
    unreachable)
  (func $exception
    throw $tag)
  (func $outer (export "outer") (result i32)
    i32.const 17)
  (func $inner (param f64) (result f64 funcref)
    local.get 0
    ref.func $nested)
  (func $nested (param i64) (result i64)
    local.get 0)
  (elem declare func $inner $nested $trap $exception)
  (func (export "go")
    ref.func $inner
    ref.func $outer
    ref.func $trap
    ref.func $exception
    call $cb)
  (func (export "get") (result funcref)
    ref.func $inner))
