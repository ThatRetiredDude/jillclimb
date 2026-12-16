"""Crate names for libraries under //extensions."""

load("//build:rust.bzl", "interpreter_library")

NAMESPACE = "jillclimb_extension"

def extension_library(name, **kwargs):
    interpreter_library(name = name, namespace = NAMESPACE, **kwargs)
