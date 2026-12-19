(module
  (memory (export "m") 1 2)
  (func (export "pages") (result i32)
    memory.size))
