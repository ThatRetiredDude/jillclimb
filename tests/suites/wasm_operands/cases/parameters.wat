(module
  (func (export "pair") (param i32 i32) (result i32 i32)
    local.get 0
    local.get 1)
  (func (export "single") (param i32) (result i32)
    local.get 0))
