(module
  (table (export "t") 1 funcref)
  (memory (export "m") 1)
  (elem func 0 0)
  (elem func 0)
  (elem func 0)
  (elem func 0)
  (elem func 0)
  (elem func 0)
  (elem func 0)
  (data "x")
  (data "")
  (data "")
  (data "")
  (data "")
  (data "")
  (data "")
  (data "")
  (data "")
  (func (export "element")
    i32.const 0
    i32.const 0
    i32.const 1
    table.init 0)
  (func (export "data")
    i32.const 0
    i32.const 0
    i32.const 1
    memory.init 0))
