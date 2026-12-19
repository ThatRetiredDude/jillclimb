(module
  (table 1 externref)
  (elem $live externref
    (ref.null extern))
  (elem $empty externref)
  (elem $later externref
    (ref.null extern))
  (func (export "init")
    (table.init $live
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))))
