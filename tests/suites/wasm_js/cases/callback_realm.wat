(module
  (type $expected (func))
  (import "app" "num" (func $num (param i32) (result f64)))
  (import "app" "big" (func $big (result i64)))
  (import "app" "pair" (func $pair (result i32 i32)))
  (import "app" "ref" (func $ref (result (ref null $expected))))
  (import "app" "simd" (func $simd (result v128)))
  (func (export "number") (result f64)
    i32.const 42
    call $num)
  (func (export "big")
    call $big
    drop)
  (func (export "pair")
    call $pair
    drop
    drop)
  (func (export "ref")
    call $ref
    drop)
  (func (export "simd")
    call $simd
    drop))
