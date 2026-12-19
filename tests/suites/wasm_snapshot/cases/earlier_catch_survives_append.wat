(module
  (tag $t (export "t") (param i32))
  (tag (export "u") (param i32 i32))
  (func (export "catch") (param exnref) (result i32)
    (block $b (result i32)
      (try_table (catch $t $b)
        (throw_ref
          (local.get 0)))
      unreachable)))
