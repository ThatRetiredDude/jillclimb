(module
      (tag $a (param i32)) (tag $b)
      (func $throw i32.const 41 throw $a)
      (func (export "test") (result i32)
        i32.const 1
        try (result i32)
          try
            try
              try
                i32.const 99 call $throw drop
              delegate 1
            catch_all
              unreachable
            end
          catch $b
            unreachable
          catch_all
            block rethrow 1 end
          end
          unreachable
        catch $a
        catch_all
          unreachable
        end
        i32.add)
      ;; The installed catch retains the try's exit and its multi-value arity.
      (func (export "caught_branch") (result i32)
        try (result i32 i32)
          call $throw unreachable
        catch $a
          i32.const 1 br 0
        end
        i32.add)
      (func (export "normal") (result i32)
        try (result i32)
          try (result i32)
            i32.const 42 br 0
          delegate 0
        catch_all unreachable
        end))
