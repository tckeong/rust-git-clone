use crate::parse_packfile::GitObjectType;
use flate2::{Decompress, FlushDecompress, Status};
use sha1::Digest;
use std::error::Error;
use std::fs;
use std::io::Cursor;

/// Robust decompression that advances the cursor ONLY by the exact compressed size.
pub fn decompress_object_data(
    reader: &mut Cursor<&[u8]>,
    expected_size: usize,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let start_pos = reader.position() as usize;
    let data = reader.get_ref();

    if start_pos >= data.len() {
        return Err("Unexpected EOF".into());
    }

    // 1. Setup Decompressor
    let input_slice = &data[start_pos..];

    // --- SAFE IMPLEMENTATION (Replaces the loop above) ---

    let mut decompressor = Decompress::new(true);
    let mut decompressed_data = Vec::with_capacity(expected_size);

    // 'decompress_vec' will read from input_slice and append to decompressed_data.
    // Crucially, it returns Status::StreamEnd when done, and we can check total_in().
    match decompressor.decompress_vec(input_slice, &mut decompressed_data, FlushDecompress::None) {
        Ok(Status::StreamEnd) => {
            // Success!
        }
        Ok(Status::Ok) => return Err("Decompression incomplete (Status::Ok)".into()),
        Ok(Status::BufError) => return Err("Decompression buffer error".into()),
        Err(e) => return Err(format!("Decompression failed: {}", e).into()),
    }

    // 3. Update Cursor Exactly
    let compressed_len = decompressor.total_in() as usize;
    reader.set_position((start_pos + compressed_len) as u64);

    // 4. Verify Size
    if decompressed_data.len() != expected_size {
        return Err(format!(
            "Size mismatch: expected {}, got {}",
            expected_size,
            decompressed_data.len()
        )
        .into());
    }

    Ok(decompressed_data)
}

/// Helper function to format, hash, and write the final Git object.
pub fn store_object(obj_type: &GitObjectType, content: Vec<u8>) -> Result<(), Box<dyn Error>> {
    // Convert the enum type to a string (e.g., Blob -> "blob")
    let type_str = match obj_type {
        GitObjectType::Commit => "commit",
        GitObjectType::Tree => "tree",
        GitObjectType::Blob => "blob",
        _ => return Err("Cannot store delta or tag objects directly".into()),
    };

    // 1. Format the Object
    // The final data structure to be hashed and stored: [type] [size]\0[content]
    let header = format!("{} {}\0", type_str, content.len());
    let mut final_object_data = header.into_bytes();
    final_object_data.extend_from_slice(&content);

    // 2. Calculate SHA-1 (Requires the 'sha1' crate)
    let hash = sha1::Sha1::digest(&final_object_data);
    let hex_hash = hex::encode(hash);

    fs::create_dir_all(format!("test/.git/objects/{}", &hex_hash[0..2]))?;

    // 3. Store Locally (Example placeholder)
    let path = format!("test/.git/objects/{}/{}", &hex_hash[0..2], &hex_hash[2..]);
    std::fs::write(path, final_object_data)?;

    println!("Stored {} object: {}", type_str, hex_hash);

    Ok(())
}
