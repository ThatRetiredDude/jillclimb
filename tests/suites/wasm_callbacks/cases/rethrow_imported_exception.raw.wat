(module
      (import "" "" (func $call))
      (tag $a (export "tag") (param i32))
      (func (export "f") (result i32)
        try (result i32)
          call $call unreachable
        catch $a
          try (result i32)
            rethrow 1
          catch $a
          end
          i32.add
        end))