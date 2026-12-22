(module
  (func (export "number") (param i64) (result f64)
    (f64.reinterpret_i64
      (local.get 0)))
  (func (export "bits") (param f64) (result i64)
    (i64.reinterpret_f64
      (local.get 0))))
