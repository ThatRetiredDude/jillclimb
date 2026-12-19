(module
  (type $vec (array i32))
  (func (export "pair") (param externref (ref extern)))
  (func (export "vec") (param externref (ref null $vec))))
