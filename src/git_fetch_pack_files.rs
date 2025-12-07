use crate::git_ref_discover::GitRef;
use reqwest::blocking::Client;
use std::error::Error;
use std::io::{Cursor, Read};
use std::str;

// The endpoint for transferring the packfile
const UPLOAD_PACK_ENDPOINT: &str = "/git-upload-pack";

/// Generates the request body for the git-upload-pack service in pkt-line format.
///
/// The format is:
/// 003cwant [head_hash] multi_ack_detailed side-band-64k thin-pack ofs-delta\n
/// 0000 (flush-pkt)
/// 0009done\n
fn generate_packfile_request_body(head_ref: &GitRef) -> Vec<u8> {
    let mut body = Vec::new();

    // 1. Construct the 'want' line with capabilities
    // Capabilities tell the server which advanced features the client supports.
    // These are common capabilities for a modern client.
    let capabilities = head_ref
        .capabilities
        .as_deref()
        .unwrap_or("multi_ack_detailed side-band-64k thin-pack ofs-delta");
    let want_line = format!("want {} {}\n", head_ref.hash, capabilities);

    // Prefix the line with its 4-byte hex length.
    // Length includes the 4-byte prefix itself + actual data.
    let len = want_line.len() + 4;
    let hex_len = format!("{:04x}", len);

    body.extend_from_slice(hex_len.as_bytes());
    body.extend_from_slice(want_line.as_bytes());

    // 2. Add the 'flush-pkt' (0000)
    body.extend_from_slice(b"0000");

    // 3. Add the 'done' packet
    // Length: 4 (prefix) + 4 ("done") + 1 ("\n") = 9
    body.extend_from_slice(b"0009done\n");

    body
}

/// Executes the POST request to fetch the packfile and returns the raw bytes.
fn fetch_packfile(repo_url: &str, head_ref: &GitRef) -> Result<Vec<u8>, Box<dyn Error>> {
    let url = format!("{}{}", repo_url.trim_end_matches('/'), UPLOAD_PACK_ENDPOINT);
    let client = Client::new();

    let request_body = generate_packfile_request_body(head_ref);

    println!("Requesting packfile for hash: {}", head_ref.hash);

    // 4. Send the POST request
    let response = client
        .post(&url)
        .header("Content-Type", "application/x-git-upload-pack-request")
        .body(request_body)
        .send()?;

    // Check if the server responded with the expected content type
    let content_type = response
        .headers()
        .get("Content-Type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if !content_type.starts_with("application/x-git-upload-pack-result") {
        return Err(format!("Unexpected response content type: {}", content_type).into());
    }

    // 5. Read the raw packfile data
    let body_bytes = response.bytes()?;
    println!("Packfile received. Total bytes: {}", body_bytes.len());

    Ok(body_bytes.to_vec())
}

/// Finds the 'PACK' signature and extracts the raw packfile data from the
/// server's side-band-64k response stream.
pub fn extract_packfile_data(response_bytes: Vec<u8>) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut reader = Cursor::new(response_bytes);
    let mut pack_data = Vec::new();
    let mut pkt_len_buffer = [0u8; 4];

    println!("Starting side-band parsing...");

    loop {
        // 1. Read the 4-byte hex length
        if reader.read_exact(&mut pkt_len_buffer).is_err() {
            // EOF reached
            break;
        }

        let hex_len = str::from_utf8(&pkt_len_buffer)?;
        let len = usize::from_str_radix(hex_len, 16)?;

        // Flush packet '0000' signals the end of the side-band data
        if len == 0 {
            println!("Side-band flush packet '0000' encountered.");
            break;
        }

        let data_len = len - 4;
        let mut data_buffer = vec![0u8; data_len];
        reader.read_exact(&mut data_buffer)?;

        // The first byte of the data payload is the channel indicator
        let channel = data_buffer[0];
        let payload = &data_buffer[1..];

        match channel {
            // Channel 1: Packfile Data
            0x01 => {
                // Collect the actual Git pack data
                pack_data.extend_from_slice(payload);
            }

            // Channel 2: Progress/Status messages
            0x02 | 0x03 => {
                let message = String::from_utf8_lossy(payload);
                println!("[GIT STATUS] {}", message.trim_end());
            }

            _ => {
                // Ignore unknown channels
            }
        }
    }

    // 2. Find the 'PACK' signature
    let pack_signature = b"PACK";

    if let Some(index) = pack_data
        .windows(4)
        .position(|window| window == pack_signature)
    {
        println!(
            "Found 'PACK' signature at byte index {}. Starting unpack process...",
            index
        );

        // Return only the bytes starting from 'PACK'
        Ok(pack_data[index..].to_vec())
    } else {
        Err("Could not find the 'PACK' signature in the response stream.".into())
    }
}

pub fn fetch_and_extract_packfile(
    repo_url: &str,
    head_ref: &GitRef,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let packfile_data = fetch_packfile(repo_url, head_ref)?;
    let extracted_packfile = extract_packfile_data(packfile_data)?;
    Ok(extracted_packfile)
}
