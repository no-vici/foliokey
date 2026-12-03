use std::path::PathBuf;

use anyhow::Result;

fn main() -> Result<()> {
    let _ = env_logger::try_init();
    let initial_file = std::env::args().nth(1).map(PathBuf::from);
    foliokey::run(initial_file)
}
