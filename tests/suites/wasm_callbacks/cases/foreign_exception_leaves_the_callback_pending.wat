(module
  (import "" "" (func $call))
  (tag $e (export "tag") (param i32))
  (func (export "catch") (result i32)
    (block $done (result i32)
      (try_table (catch $e $done)
        (call $call))
      unreachable)))
