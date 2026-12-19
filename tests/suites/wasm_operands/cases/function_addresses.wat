(module
  (func $f (export "f"))
  (global (export "g") funcref
    (ref.func $f))
  (func (export "get") (result funcref)
    ref.func $f))
