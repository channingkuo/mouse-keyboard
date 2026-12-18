//! Bounded wire format for the v3 on-demand clipboard stream.

use std::collections::HashSet;

use crate::Result;

pub(super) const MARKER: u8 = 0x46;
pub(super) const DESCRIBE: u8 = 1;
pub(super) const READ: u8 = 2;
pub const MAX_RANGE: usize = 256 * 1024;
pub(super) const MAX_MANIFEST: usize = 64 * 1024;
pub const MAX_FILES: usize = 128;
pub(super) const MAX_BYTES: u64 = 1024 * 1024 * 1024;
pub(super) const STREAM_HEADER: usize = 33;
pub(super) const FRAME_HEADER: usize = 9;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDescription {
    pub name: String,
    pub length: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct FileRevision {
    pub generation: u64,
    pub file_generation: u64,
    pub version: u64,
}

pub(super) fn stream_header(revision: FileRevision, batch: u64) -> [u8; STREAM_HEADER] {
    let mut bytes = [0; STREAM_HEADER];
    bytes[0] = MARKER;
    bytes[1..9].copy_from_slice(&revision.generation.to_be_bytes());
    bytes[9..17].copy_from_slice(&revision.file_generation.to_be_bytes());
    bytes[17..25].copy_from_slice(&revision.version.to_be_bytes());
    bytes[25..33].copy_from_slice(&batch.to_be_bytes());
    bytes
}

pub(super) fn parse_header(bytes: &[u8; STREAM_HEADER]) -> Result<(FileRevision, u64)> {
    let integer = |start| u64::from_be_bytes(bytes[start..start + 8].try_into().unwrap());
    let revision = FileRevision {
        generation: integer(1),
        file_generation: integer(9),
        version: integer(17),
    };
    let batch = integer(25);
    if bytes[0] != MARKER
        || revision.generation == 0
        || revision.file_generation == 0
        || revision.version == 0
        || batch == 0
    {
        return Err("Invalid clipboard file stream header".into());
    }
    Ok((revision, batch))
}

pub(super) fn encode_frame(sequence: u64, kind: u8, payload: &[u8]) -> Vec<u8> {
    let length = FRAME_HEADER + payload.len();
    let mut bytes = Vec::with_capacity(length + 4);
    bytes.extend_from_slice(&(length as u32).to_be_bytes());
    bytes.extend_from_slice(&sequence.to_be_bytes());
    bytes.push(kind);
    bytes.extend_from_slice(payload);
    bytes
}

pub(super) async fn read_frame(
    recv: &mut quinn::RecvStream,
    payload_limit: usize,
) -> Result<Option<(u64, u8, Vec<u8>)>> {
    let mut prefix = [0; 4];
    match recv.read_exact(&mut prefix).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let length = u32::from_be_bytes(prefix) as usize;
    if !(FRAME_HEADER..=FRAME_HEADER + payload_limit).contains(&length) {
        return Err("Invalid clipboard file frame size".into());
    }
    let mut header = [0; FRAME_HEADER];
    recv.read_exact(&mut header).await?;
    let sequence = u64::from_be_bytes(header[..8].try_into()?);
    let kind = header[8];
    if sequence == 0 || !matches!(kind, DESCRIBE | READ) {
        return Err("Invalid clipboard file frame".into());
    }
    let mut payload = vec![0; length - FRAME_HEADER];
    recv.read_exact(&mut payload).await?;
    Ok(Some((sequence, kind, payload)))
}

pub(super) fn validate_names(files: &[FileDescription]) -> Result<()> {
    if files.is_empty() || files.len() > MAX_FILES {
        return Err("Invalid clipboard file count".into());
    }
    let mut total = 0u64;
    let mut names = HashSet::with_capacity(files.len());
    let mut encoded_length = 4;
    for file in files {
        let name = &file.name;
        let folded = name.to_uppercase();
        let stem = folded.split('.').next().unwrap().trim_end_matches(' ');
        let device = matches!(stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
            || stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|suffix| {
                    matches!(
                        suffix,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                });
        if name.is_empty()
            || name.len() > 255
            || name.encode_utf16().count() > 255
            || name.ends_with([' ', '.'])
            || name
                .chars()
                .any(|ch| ch.is_control() || r#"<>:"/\|?*"#.contains(ch))
            || device
            || !names.insert(folded)
        {
            return Err("Invalid clipboard file name".into());
        }
        encoded_length += 10 + name.len();
        total = total
            .checked_add(file.length)
            .ok_or("Clipboard files exceed size limit")?;
    }
    if total > MAX_BYTES || encoded_length > MAX_MANIFEST {
        return Err("Clipboard files exceed size limit".into());
    }
    Ok(())
}

pub(super) fn encode_manifest(files: &[FileDescription]) -> Result<Vec<u8>> {
    validate_names(files)?;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&(files.len() as u32).to_be_bytes());
    for file in files {
        bytes.extend_from_slice(&(file.name.len() as u16).to_be_bytes());
        bytes.extend_from_slice(file.name.as_bytes());
        bytes.extend_from_slice(&file.length.to_be_bytes());
    }
    Ok(bytes)
}

pub(super) fn decode_manifest(mut bytes: &[u8]) -> Result<Vec<FileDescription>> {
    let invalid = "Invalid clipboard file manifest";
    if !(4..=MAX_MANIFEST).contains(&bytes.len()) {
        return Err(invalid.into());
    }
    let count = u32::from_be_bytes(take(&mut bytes, 4)?.try_into()?) as usize;
    if !(1..=MAX_FILES).contains(&count) {
        return Err(invalid.into());
    }
    let mut files = Vec::with_capacity(count);
    for _ in 0..count {
        let length = u16::from_be_bytes(take(&mut bytes, 2)?.try_into()?) as usize;
        let name = std::str::from_utf8(take(&mut bytes, length)?)?.to_owned();
        let length = u64::from_be_bytes(take(&mut bytes, 8)?.try_into()?);
        files.push(FileDescription { name, length });
    }
    if !bytes.is_empty() {
        return Err(invalid.into());
    }
    validate_names(&files)?;
    Ok(files)
}

fn take<'a>(bytes: &mut &'a [u8], count: usize) -> Result<&'a [u8]> {
    let (head, tail) = bytes
        .split_at_checked(count)
        .ok_or("Truncated clipboard file manifest")?;
    *bytes = tail;
    Ok(head)
}

pub(super) fn range(
    file: &FileDescription,
    offset: u64,
    length: usize,
) -> std::result::Result<(), u8> {
    if length > MAX_RANGE {
        return Err(2);
    }
    if offset == file.length && length != 0 {
        return Err(1);
    }
    if offset
        .checked_add(length as u64)
        .is_none_or(|end| end > file.length)
    {
        return Err(2);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_v3_vectors_and_malformed_manifests() {
        let revision = FileRevision {
            generation: 1,
            file_generation: 2,
            version: 3,
        };
        let header = stream_header(revision, 4);
        assert_eq!(
            header,
            [
                0x46, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0,
                0, 0, 0, 0, 0, 4
            ]
        );
        assert_eq!(parse_header(&header).unwrap(), (revision, 4));
        let files = vec![FileDescription {
            name: "图".into(),
            length: 7,
        }];
        let encoded = [0, 0, 0, 1, 0, 3, 0xe5, 0x9b, 0xbe, 0, 0, 0, 0, 0, 0, 0, 7];
        assert_eq!(encode_manifest(&files).unwrap(), encoded);
        assert_eq!(decode_manifest(&encoded).unwrap(), files);
        assert!(decode_manifest(&encoded[..16]).is_err());
        assert_eq!(range(&files[0], 7, 1), Err(1));
        assert_eq!(range(&files[0], 6, 2), Err(2));
        for name in ["../photo", "NUL.jpg", "file:stream", "COM².txt", "end."] {
            assert!(encode_manifest(&[FileDescription {
                name: name.into(),
                length: 0
            }])
            .is_err());
        }
    }
}
