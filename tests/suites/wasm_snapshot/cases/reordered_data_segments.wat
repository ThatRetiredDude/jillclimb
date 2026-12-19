(module
  (memory 1)
  (data "a")
  (data "b")
  (data "c")
  (func (export "copy") (result i32)
    i32.const 0
    i32.const 0
    i32.const 1
    memory.init 0
    i32.const 0
    i32.load8_u))
