(module
  (memory (export "mem") 1 2 shared)
  (data
    (i32.const 0) "*")
  (func (export "read") (result i32)
    (i32.load8_u
      (i32.const 0))))
