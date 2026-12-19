(module
  (tag $a (export "a"))
  (tag $b (export "b"))
  (func (export "which") (param exnref) (result i32)
    (block $b
      (block $a
        (try_table (catch $a $a) (catch $b $b)
          (throw_ref
            (local.get 0)))
        unreachable)
      (return
        (i32.const 0)))
    (i32.const 1)))
