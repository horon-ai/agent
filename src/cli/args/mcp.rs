use clap::Subcommand;

#[derive(Subcommand, Debug)]
pub(crate) enum McpCommand {
    /// Connect once, list server info/tools, and disconnect (never starts OAuth login)
    Test {
        /// Server name from the merged MCP configuration, including disabled entries
        server: String,
    },
    /// List configured servers and local authentication state without connecting
    List {
        /// Print machine-readable output, excluding credentials
        #[arg(long)]
        json: bool,
    },
    /// Explicitly sign in to a configured remote MCP server using OAuth
    Login {
        /// Server name from the merged MCP configuration
        server: String,
        /// Print the authorization URL instead of opening a local browser
        #[arg(long)]
        no_browser: bool,
    },
    /// Forget local OAuth credentials (does not revoke tokens or remove static headers)
    Logout {
        /// Server name from the merged MCP configuration
        server: String,
    },
}
