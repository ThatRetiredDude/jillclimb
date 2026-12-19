(module
  (tag (export "public") (export "again") (param i32))
  (tag $private (param i32))
  (func (export "raise")
    i32.const 42
    throw $private))
