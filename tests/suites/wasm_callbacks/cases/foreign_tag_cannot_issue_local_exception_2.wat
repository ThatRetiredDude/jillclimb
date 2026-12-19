(module
  (import "" "" (func $call))
  (tag $private (param i32))
  (func (export "catch") (result i32)
    (block $done (result i32)
      (try_table (catch $private $done)
        (call $call))
      i32.const 42)))
