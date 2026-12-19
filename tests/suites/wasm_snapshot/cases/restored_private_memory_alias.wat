(module
  (memory (export "m") 1)
  (memory $private 1)
  (func (export "read") (result i32 i32)
    (i32.load
      (i32.const 0))
    (i32.load $private
      (i32.const 0))))
