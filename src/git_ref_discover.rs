use reqwest::blocking::Client;
use std::collections::HashMap;
use std::error::Error;
use std::io::{Cursor, Read};

// The endpoint for discovering Git references
const GIT_SERVICE_ENDPOINT: &str = "/info/refs?service=git-upload-pack";

/// Represents a discovered Git reference (branch or tag).
#[derive(Debug, PartialEq, Eq)]
pub struct GitRef {
    pub hash: String,
    pub name: String,
    pub capabilities: Option<String>,
}

impl GitRef {
    pub fn new(hash: String, name: String, capabilities: Option<String>) -> Self {
        GitRef {
            hash,
            name,
            capabilities,
        }
    }
}

/// Discovers and returns a map of all references (branch/tag names to their hashes)
/// from the remote Git repository using the Smart HTTP protocol.
pub fn discover_references(repo_url: &str) -> Result<HashMap<String, GitRef>, Box<dyn Error>> {
    // 1. Construct the full URL and create the HTTP client
    let url = format!("{}{}", repo_url.trim_end_matches('/'), GIT_SERVICE_ENDPOINT);
    let client = Client::new();

    println!("Fetching references from: {}", url);

    // 2. Make the GET request with the necessary header
    let response = client
        .get(&url)
        .header("Accept", "application/x-git-upload-pack-advertisement")
        .send()?;

    // 3. Read the full response body into a byte buffer
    let body = response.bytes()?;

    // --- Start Pkt-Line Parsing ---
    // The advertisement starts with a few capability lines before the refs list.
    // We parse lines until we hit the '0000' flush packet or EOF.

    // Skip the first line which is typically a header and the capability negotiation
    // A robust parser would validate the capability lines, but for simplicity, we skip them.
    // Convert bytes::Bytes to &[u8] for Cursor
    let mut refs = HashMap::new();
    let mut line_buffer = [0u8; 4]; // Buffer for the 4-byte hex length
    let mut reader = Cursor::new(body.as_ref());

    // Skip the first two lines (header and capabilities)
    consume_pkt_line(&mut reader)?;
    consume_pkt_line(&mut reader)?;

    loop {
        // Read the 4-byte hex length
        if reader.read_exact(&mut line_buffer).is_err() {
            // EOF reached before a valid pkt-line length
            break;
        }

        let str_len = std::str::from_utf8(&line_buffer)?;
        let hex_len = u16::from_str_radix(str_len, 16)? as usize;

        // The '0000' length is the flush packet, signaling the end of the list.
        if hex_len == 0 {
            println!("Flush packet '0000' received. References discovery complete.");
            break;
        }

        // The actual line data length is `len - 4` (to exclude the 4-byte length prefix itself)
        let data_len = hex_len - 4;

        // Read the actual data (the SHA-1 and the ref name)
        let mut data_buffer = vec![0u8; data_len];
        reader.read_exact(&mut data_buffer)?;
        let line = String::from_utf8(data_buffer)?;

        // The line format is: [SHA-1] [ref_name] [optional capabilities]
        if let Some((hash, ref_with_capabilities)) = line.split_once(' ') {
            // Further split to separate the ref name from capabilities (e.g., "HEAD\0multi_ack")
            let (name, capabilities) = ref_with_capabilities
                .split_once('\0')
                .unwrap_or((ref_with_capabilities, ""));

            // Check if it's a valid ref and not just capabilities
            if !hash.is_empty() && !name.is_empty() {
                refs.insert(
                    name.to_string(),
                    GitRef::new(
                        hash.to_string(),
                        name.to_string(),
                        Some(capabilities.to_string()),
                    ),
                );

                println!("    Found ref: {} -> {}", name, hash);
            }
        }
    }

    Ok(refs)
}

// Helper function to consume and ignore a pkt-line's data (used for headers)
fn consume_pkt_line(reader: &mut Cursor<&[u8]>) -> Result<(), Box<dyn Error>> {
    let mut line_buffer = [0u8; 4];
    reader.read_exact(&mut line_buffer)?;
    let str_len = std::str::from_utf8(&line_buffer)?;
    let hex_len = u16::from_str_radix(str_len, 16)? as usize;

    if hex_len > 4 {
        // Only read if there is actual data beyond the 4-byte prefix
        let data_len = hex_len - 4;
        let mut data_buffer = vec![0u8; data_len];
        reader.read_exact(&mut data_buffer)?;
    }

    Ok(())
}
