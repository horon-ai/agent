//! `horon package` command line: one subcommand per catalog operation.
//!
//! Installing is the only way a package enters the catalog. The project scope
//! exists only when `--project` names a root; running the command inside a
//! project never picks that project up on its own.

use std::path::PathBuf;

use clap::{Subcommand, ValueEnum};

use crate::packages::PackageKind;

#[derive(Subcommand, Debug)]
pub(crate) enum PackageCommand {
    /// Install a Horon package, pi script or npm: package into the shared catalog
    Install {
        /// Horon directory, pi .ts/.js file, or npm:name[@version]
        #[arg(value_name = "SOURCE")]
        directory: PathBuf,

        /// Discover pi entries in this directory (requires Node.js and npm)
        #[arg(long)]
        pi: bool,

        /// Scope the package to this canonical project root instead of the user
        #[arg(long, value_name = "DIR")]
        project: Option<PathBuf>,

        /// Replace the catalog record that already holds this package's ID
        #[arg(long)]
        replace: bool,
    },

    /// List catalog records with their kind, state, scope, version and source
    List {
        /// Only list packages of this kind
        #[arg(long, value_enum, value_name = "KIND")]
        kind: Option<PackageKindArg>,
    },

    /// Check every published copy against its recorded hashes
    Verify,

    /// Resume loading a disabled package from its installed copy
    Enable { id: String },

    /// Run a declared package command in a fresh session without a model call
    Invoke {
        /// Package and command, e.g. pi-event-bus:emit
        name: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        arguments: Vec<String>,
    },

    /// Stop loading a package without removing its copy
    Disable {
        /// Package ID shown by `horon package list`
        id: String,
    },

    /// Remove a package; its ID stays reserved until an explicit replace
    Remove {
        /// Package ID shown by `horon package list`
        id: String,
    },
}

/// The package kinds a user may filter by.
#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum PackageKindArg {
    /// Native executable with its own declarations
    Extension,
    /// Extension bundled with resources such as skills, rules or commands
    Plugin,
}

impl From<PackageKindArg> for PackageKind {
    fn from(value: PackageKindArg) -> Self {
        match value {
            PackageKindArg::Extension => Self::Extension,
            PackageKindArg::Plugin => Self::Plugin,
        }
    }
}
