//! Compiler operations for a single source with the fixed runner's host,
//! policy and script or module goal.
#![forbid(unsafe_code)]

use std::fmt::Debug;

use jillclimb::{
    Budget, CacheError, CacheReader, CompileError, CompileOptions, Goal, Host, Kind, LowerAccess,
    Node, ParseHost, Policy, Program, Tree, compile, import_cache, parse,
};
use jillclimb_immediate_executor::run;

pub type Code = Program<Vec<u8>>;

pub trait CompilerHost:
    Host<Error: Debug>
    + ParseHost<GrammarError = Self::Error, ParseNodes = Vec<Node>>
    + LowerAccess<CodeError = Self::Error, BytecodeBuffer = Vec<u8>>
{
}

impl<H> CompilerHost for H where
    H: Host<Error: Debug>
        + ParseHost<GrammarError = Self::Error, ParseNodes = Vec<Node>>
        + LowerAccess<CodeError = Self::Error, BytecodeBuffer = Vec<u8>>
{
}

pub struct Source<'a, H> {
    pub host: &'a H,
    pub text: &'a str,
    pub options: CompileOptions,
    pub policy: &'a Policy,
}

impl<H: CompilerHost> Source<'_, H> {
    pub fn root(&self) -> Kind {
        match self.options.goal {
            Goal::Script => Kind::Script,
            Goal::Module => Kind::Module,
        }
    }

    pub fn parse(&self) -> Result<Tree<Vec<Node>>, CompileError<H::Error>> {
        run(parse(self.host, self.text, self.options, self.policy))
    }

    #[inline]
    pub fn compile(&self) -> Result<Code, CompileError<H::Error>> {
        run(compile(self.host, self.text, self.options, self.policy))
    }

    pub fn import<R>(&self, reader: &mut R) -> Result<Code, CacheError<H::Error, R::Error>>
    where
        R: CacheReader,
    {
        run(import_cache(
            self.host,
            self.text,
            self.options,
            self.policy,
            reader,
        ))
    }

    /// # Panics
    /// If an image or the resources required for comparison are unavailable.
    pub fn identical(&self, code: &Code, expected: &Code) -> bool {
        code.options() == expected.options()
            && code
                .borrowed()
                .unwrap()
                .identical(
                    self.host,
                    &mut Budget::new(self.policy),
                    &expected.borrowed().unwrap(),
                )
                .unwrap()
    }
}
