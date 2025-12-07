use crate::utils::{decompress_object_data, store_object};
use byteorder::{BigEndian, ReadBytesExt};
use flate2::{Decompress, FlushDecompress, Status};
use std::error::Error;
use std::io::{Cursor, Read};

// --- Custom Git Object Types ---
#[derive(Debug, PartialEq)]
pub enum GitObjectType {
    Commit = 1,
    Tree = 2,
    Blob = 3,
    Tag = 4,
    OfsDelta = 6,
    RefDelta = 7,
    Invalid,
}

// You need a way to represent the Base ID for a delta
#[derive(Debug)]
pub enum DeltaBaseId {
    Offset(i64),  // For OFS_DELTA (Negative offset)
    Sha1(String), // For REF_DELTA (20-byte SHA-1 hash)
}

// Struct to store deferred delta objects for the second pass
#[derive(Debug)]
pub struct DeferredDelta {
    pub base_id: DeltaBaseId,
    pub compressed_data: Vec<u8>,
    pub uncompressed_delta_size: usize,
}

impl DeferredDelta {
    pub fn new(
        base_id: DeltaBaseId,
        compressed_data: Vec<u8>,
        uncompressed_delta_size: usize,
    ) -> Self {
        DeferredDelta {
            base_id,
            compressed_data,
            uncompressed_delta_size,
        }
    }
}

impl From<u8> for GitObjectType {
    fn from(value: u8) -> Self {
        match value {
            1 => GitObjectType::Commit,
            2 => GitObjectType::Tree,
            3 => GitObjectType::Blob,
            4 => GitObjectType::Tag,
            6 => GitObjectType::OfsDelta,
            7 => GitObjectType::RefDelta,
            _ => GitObjectType::Invalid,
        }
    }
}

// --- 1. Read the Packfile Header ---

/// Parses the 12-byte packfile header.
///
/// Returns the version and the total object count.
fn read_packfile_header(reader: &mut Cursor<&[u8]>) -> Result<(u32, u32), Box<dyn Error>> {
    let mut signature = [0u8; 4];
    reader.read_exact(&mut signature)?;

    // Check for "PACK" signature
    if &signature != b"PACK" {
        return Err("Packfile signature is not 'PACK'".into());
    }

    // Read the 4-byte version number (Big-Endian)
    let version = reader.read_u32::<BigEndian>()?;

    // Read the 4-byte object count (Big-Endian)
    let object_count = reader.read_u32::<BigEndian>()?;

    println!(
        "PACK Header: Version={}, Object Count={}",
        version, object_count
    );

    if version != 2 {
        eprintln!("Warning: Packfile version is {}, expected 2.", version);
    }

    Ok((version, object_count))
}

// --- 2. Parse Variable-Length Object Header (Type and Size) ---

/// Parses the variable-length header for a single Git object entry.
///
/// This reads the object type and the uncompressed size from the stream.
fn parse_packfile_header(
    reader: &mut Cursor<&[u8]>,
) -> Result<(GitObjectType, usize), Box<dyn Error>> {
    // Read the first byte to get the initial type and size fragment
    let first_byte = reader.read_u8()?;

    // The continuation bit (highest bit: 0x80)
    let mut continuation = (first_byte & 0x80) != 0;

    // The object type is in bits 4-6
    let git_obj_type_u8 = (first_byte >> 4) & 0x07; // Mask and shift to get the 3 type bits
    let git_obj_type = GitObjectType::from(git_obj_type_u8);

    // The initial 4 bits of size are in bits 0-3
    let mut size: usize = (first_byte & 0x0F) as usize;

    let mut shift = 4; // Start shifting size bits by 4

    // Loop until the continuation bit is 0
    while continuation {
        let byte = reader.read_u8()?;

        // Check the continuation bit of the current byte (0x80)
        continuation = (byte & 0x80) != 0;

        // Extract the 7 size bits (bits 0-6)
        let value = (byte & 0x7F) as usize;

        // Add the new 7 bits to the size, shifted appropriately
        // The size grows exponentially: 4 bits, then 7 bits, then 7 bits...
        size |= value << shift;

        shift += 7;
    }

    // The size of delta objects is the size of the base object, not the delta instructions,
    // but the encoding here returns the size of the delta instruction stream.
    // For simplicity, we just return the decoded size here.

    Ok((git_obj_type, size))
}

pub fn parse_packfile(data: &[u8]) -> Result<Vec<DeferredDelta>, Box<dyn Error>> {
    let mut reader = Cursor::new(data);

    // 1. Read the packfile header
    let (_version, object_count) = read_packfile_header(&mut reader)?;

    println!("Parsing {} objects in packfile...", object_count);

    let mut deferred_deltas = Vec::new();

    // 2. Parse each object entry
    for i in 0..object_count {
        let (obj_type, obj_size) = parse_packfile_header(&mut reader)?;

        println!("Object {}: Type={:?}, Size={}", i + 1, obj_type, obj_size);

        match obj_type {
            GitObjectType::Blob | GitObjectType::Tree | GitObjectType::Commit => {
                let decompressed_data = decompress_object_data(&mut reader, obj_size)?;
                store_object(&obj_type, decompressed_data)?;
            }

            GitObjectType::OfsDelta => {
                // DELTA 1: Read the variable-length negative offset for the base object
                let offset = read_delta_offset(&mut reader)?;
                let base_id = DeltaBaseId::Offset(offset);

                // Read the rest of the object payload (compressed delta instructions)
                // We read until the end of the Zlib compressed block.
                let compressed_data = read_compressed_data_to_end(&mut reader)?;

                deferred_deltas.push(DeferredDelta::new(base_id, compressed_data, obj_size));
            }

            GitObjectType::RefDelta => {
                // DELTA 2: Read the 20-byte SHA-1 hash for the base object
                let hash = read_delta_sha1(&mut reader)?;
                let base_id = DeltaBaseId::Sha1(hash);

                // Read the rest of the object payload (compressed delta instructions)
                let compressed_data = read_compressed_data_to_end(&mut reader)?;

                deferred_deltas.push(DeferredDelta::new(base_id, compressed_data, obj_size));
            }

            _ => {
                continue;
            }
        }
    }

    Ok(deferred_deltas)
}

/// Safely advances the reader past a compressed Zlib block and returns the raw compressed bytes.
fn read_compressed_data_to_end(reader: &mut Cursor<&[u8]>) -> Result<Vec<u8>, Box<dyn Error>> {
    let start_pos = reader.position() as usize;
    let data_len = reader.get_ref().len(); // Get the length without holding a reference

    if start_pos >= data_len {
        return Err("Unexpected EOF before reading compressed data".into());
    }

    // 1. Initialize the low-level decompressor
    let mut decompressor = Decompress::new(true); // true = expect Zlib header
    let mut out_buffer = [0u8; 4096]; // Temporary buffer to discard uncompressed data
    let input_slice = &reader.get_ref()[start_pos..];

    loop {
        let total_in = decompressor.total_in() as usize;

        if total_in >= input_slice.len() {
            return Err("Corrupt packfile: Zlib stream truncated".into());
        }

        // 2. Feed the decompressor chunks of the input
        let res = decompressor.decompress(
            &input_slice[total_in..],
            &mut out_buffer,
            FlushDecompress::None,
        )?;

        match res {
            Status::StreamEnd => break, // Found the exact end of the Zlib stream
            Status::Ok | Status::BufError => continue, // Keep processing
        }
    }

    // 3. Calculate exact consumption
    let compressed_len = decompressor.total_in() as usize;

    // 4. Update the cursor position exactly past the compressed block
    reader.set_position((start_pos + compressed_len) as u64);

    // 5. Return the raw compressed slice for future use (or discard)
    Ok(reader.get_ref()[start_pos..start_pos + compressed_len].to_vec())
}

/// Reads the variable-length negative offset for an OFS_DELTA object.
///
/// The offset is calculated based on the current position (after the offset bytes
/// are read) subtracted by the decoded value.
pub fn read_delta_offset(reader: &mut Cursor<&[u8]>) -> Result<i64, Box<dyn Error>> {
    let mut offset: i64 = 0;
    let mut shift = 0;

    loop {
        let byte = reader.read_u8()?;

        // 1. Accumulate the value (7 bits per byte)
        // Bit 7 is the continuation bit.
        let value = (byte & 0x7F) as i64;

        // We use OR assignment to correctly combine the bits.
        // The first byte's value is shifted by 0, the second by 7, the third by 14, etc.
        offset |= value << shift;

        // 2. Check the continuation bit
        if (byte & 0x80) == 0 {
            // Continuation bit is 0, this is the last byte.
            break;
        }

        shift += 7;
    }

    // Git offset calculation is non-standard:
    // The final offset is calculated as: current_pos - decoded_value.
    // The decoded_value is *one greater* than what the base offset needs to be.
    // Base Offset = Current Position - Decoded Value
    // We adjust the offset calculation based on the documented Git format:

    // The decoded offset represents the distance from the END of the delta object's
    // header (where the cursor currently sits) back to the start of the base object.

    // The decoded value is: (byteN * 2^7 * ... * 2^7) + ... + (byte1 * 2^7) + byte0
    // Git's documentation indicates the final offset is:
    // Base Offset = Current Position (before this read) - Decoded Value.

    // The Git packfile format uses the value to calculate the base object's offset relative
    // to the end of the delta object's header.
    // Base_Offset_in_Packfile = Current_Cursor_Position - Decoded_Offset_Value

    let end_pos_after_read = reader.position() as i64;

    // This formula ensures the resulting offset is negative (relative to the end of the delta header)
    let base_offset = end_pos_after_read - offset;

    // NOTE: This value is a packfile offset, not a negative delta distance.
    // It's the absolute position of the base object's header within the packfile.
    // We return this absolute offset (i64 for safety).

    Ok(base_offset)
}

/// Reads the 20-byte SHA-1 hash for a REF_DELTA object.
pub fn read_delta_sha1(reader: &mut Cursor<&[u8]>) -> Result<String, Box<dyn Error>> {
    let mut hash_bytes = [0u8; 20];

    // Read exactly 20 bytes from the stream
    reader.read_exact(&mut hash_bytes)?;

    // Convert the 20 bytes into a 40-character hexadecimal string for use as a key.
    let hash_hex = hash_bytes
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect::<String>();

    Ok(hash_hex)
}
