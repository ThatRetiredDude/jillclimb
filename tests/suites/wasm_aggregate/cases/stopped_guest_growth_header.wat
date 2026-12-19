(module
  (memory (export "m") 0 1)
  (memory 0)
  (memory 0)
  (memory 0)
  (memory 0)
  (func (export "grow") (result i32)
    i32.const 1
    memory.grow))
