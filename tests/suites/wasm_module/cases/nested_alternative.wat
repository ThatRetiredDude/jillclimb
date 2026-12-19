(module
  (func (export "f") (result i32)
    i32.const 1
    if
      i32.const 0
      if
        i32.const 3
        return
      else
        i32.const 8
        return
      end
    end
    i32.const 2))
