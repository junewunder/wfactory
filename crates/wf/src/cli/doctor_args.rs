use crate::install::OwnApp;

#[derive(Debug, Clone, Default, clap::Args)]
pub struct DoctorArgs {
    #[arg(
        long = "app",
        value_name = "APP",
        help = "Check the private server that setup --private put in your own settings of this app, and start that one in place of the server in .mcp.json; repeat it for each app"
    )]
    pub apps: Vec<OwnApp>,
}
