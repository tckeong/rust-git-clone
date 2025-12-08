mod git_fetch_pack_files;
mod git_ref_discover;
mod parse_packfile;
mod utils;

use git_fetch_pack_files::fetch_and_extract_packfile;
use git_ref_discover::discover_references;
use parse_packfile::parse_packfile;

use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    let repo_url = "https://github.com/tckeong/aoc.git";
    let references = discover_references(repo_url)?;
    let head_ref = references
        .get("HEAD")
        .ok_or("HEAD reference not found in discovered references")?;

    let packfile_data = fetch_and_extract_packfile(repo_url, head_ref)?;
    let _deferred_deltas = parse_packfile(&packfile_data)?;

    Ok(())
}
