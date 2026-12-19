(module
  (tag $hit)
  (tag $miss)
  (func (export "f") (result i32)
    block end
    try (result i32)
      throw $hit
    catch $miss
      i32.const 7
    catch_all
      i32.const 8
    end))
