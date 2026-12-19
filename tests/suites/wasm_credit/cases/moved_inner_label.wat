(module
  (tag $e)
  (func (export "warm")
    block
      block
        block
        end
      end
    end)
  (func (export "branch")
    block
      block
        block
          block
            br 1
          end
        end
        unreachable
      end
      return
    end)
  (func (export "handler")
    block
      try_table (catch $e 1)
        try_table (catch $e 0)
          block
            throw $e
          end
        end
      end
      unreachable
    end))
