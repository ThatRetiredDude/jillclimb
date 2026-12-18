(module
  (memory (export "mem") 1)
  (func (export "grow") (result i32)
    i32.const 0
    memory.grow)
  (func (export "noop")))
