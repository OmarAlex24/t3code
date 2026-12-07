//! The `t3` command line (`apps/server/src/binCli.ts`): server flags and subcommands.
//!
//! SCAFFOLD: the lane fills this in.

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    /// Run the server with these `t3-server` arguments.
    Serve(Vec<String>),
}

/// Parses `args` (without the program name).
pub fn parse(args: Vec<String>) -> Invocation {
    Invocation::Serve(args)
}
