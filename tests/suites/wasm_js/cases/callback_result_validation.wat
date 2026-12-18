(module
  (type $expected (func))
  (import "app" "call" (func $callback (result (ref null $expected) i32)))
  (func (export "good") (type $expected))
  (func (export "bad") (param i32))
  (func (export "test") (result i32)
    (block $caught
      (try_table (catch_all $caught)
        call $callback
        drop
        drop
        i32.const 0
        return))
    i32.const 1))
