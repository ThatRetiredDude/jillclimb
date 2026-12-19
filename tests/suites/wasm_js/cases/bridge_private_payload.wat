(module
  (tag $secret (param i32))
  (tag $public (export "tag") (param i32))
  (func (export "private")
    i32.const 42
    throw $secret)
  (func (export "public")
    i32.const 7
    throw $public))
