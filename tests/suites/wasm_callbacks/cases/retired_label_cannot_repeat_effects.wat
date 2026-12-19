(module
  (func (export "once") (result i32)
    (local i32)
    block
      block
        nop
      end
      local.get 0
      i32.const 1
      i32.add
      local.set 0
      block
        br 0
      end
    end
    local.get 0))
