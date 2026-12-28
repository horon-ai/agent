//! Arguments of `approvals grants`.

#[derive(clap::Args, Debug)]
pub(crate) struct GrantsArgs {
    #[command(subcommand)]
    pub(crate) action: GrantsAction,
}

#[derive(clap::Subcommand, Debug)]
pub(crate) enum GrantsAction {
    /// List stored scoped approval grants, read-only. Expired ones are marked
    List {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },

    /// Revoke grants so the next matching action asks again
    Revoke {
        /// Grant ids from `approvals grants list`
        #[arg(value_name = "ID", required_unless_present = "all", conflicts_with = "all")]
        ids: Vec<String>,

        /// Revoke every stored grant. Prints what it covers first and needs --yes
        #[arg(long)]
        all: bool,

        /// Confirm a bulk revocation
        #[arg(long, requires = "all")]
        yes: bool,
    },
}

/// `horon permissions`: without a command, the list.
#[derive(clap::Args, Debug)]
pub(crate) struct PermissionsArgs {
    #[command(subcommand)]
    pub(crate) command: Option<PermissionsCommand>,
}

#[derive(clap::Subcommand, Debug)]
pub(crate) enum PermissionsCommand {
    /// Allow the action that a request asks for
    Approve {
        /// Request ID, as `horon permissions` lists it
        id: String,
        /// Message the agent reads with the answer
        #[arg(long, value_name = "TEXT")]
        note: Option<String>,
    },
    /// Refuse the action that a request asks for
    Deny {
        /// Request ID, as `horon permissions` lists it
        id: String,
        /// Message the agent reads with the answer, such as the reason
        #[arg(long, value_name = "TEXT")]
        note: Option<String>,
    },
}
