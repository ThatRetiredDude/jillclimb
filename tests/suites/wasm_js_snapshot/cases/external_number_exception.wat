(module
  (import "" "tag" (tag $tag (param externref)))
  (import "" "raise" (func $raise))
  (func (export "read") (result externref)
    (block $caught (result externref)
      (try_table (catch $tag $caught)
        call $raise)
      unreachable)))
