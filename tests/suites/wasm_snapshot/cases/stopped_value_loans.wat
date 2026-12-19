(module
  (global (export "g") (mut externref)
    (ref.null extern))
  (tag (export "t") (param externref externref externref)))
