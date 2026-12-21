//! A ZIP's list of entries, read from its central directory (APPNOTE 6.3, ZIP64 included).
//! Nothing is decompressed and nothing is written anywhere.

/// One entry, as the archive names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// The size it unpacks to.
    pub size: u64,
    pub folder: bool,
    /// It needs a password to unpack.
    pub encrypted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    /// At most the limit asked for.
    pub entries: Vec<Entry>,
    /// How many the archive holds.
    pub total: u64,
    /// Any entry, listed or not, needs a password.
    pub encrypted: bool,
}

const END: &[u8] = b"PK\x05\x06";
const END_64: &[u8] = b"PK\x06\x06";
const LOCATOR_64: &[u8] = b"PK\x06\x07";
const RECORD: &[u8] = b"PK\x01\x02";
const END_LEN: usize = 22;
const RECORD_LEN: usize = 46;

fn number(bytes: &[u8], at: usize, len: usize) -> Option<u64> {
    let field = bytes.get(at..at.checked_add(len)?)?;
    Some(
        field
            .iter()
            .rev()
            .fold(0, |n, &byte| (n << 8) | u64::from(byte)),
    )
}

fn offset(value: u64) -> Option<usize> {
    usize::try_from(value).ok()
}

/// The listing of `bytes`, keeping at most `limit` entries; `None` when they are not a whole,
/// readable ZIP.
#[must_use]
pub fn list(bytes: &[u8], limit: usize) -> Option<Listing> {
    // The end record is last, followed only by a comment of at most 65,535 bytes.
    let last = bytes.len().checked_sub(END_LEN)?;
    let end = (last.saturating_sub(usize::from(u16::MAX))..=last)
        .rev()
        .find(|&at| bytes[at..].starts_with(END))?;
    let mut total = number(bytes, end + 10, 2)?;
    let mut size = number(bytes, end + 12, 4)?;
    let mut start = number(bytes, end + 16, 4)?;
    // Where the directory ends.
    let mut directory_end = end;
    if let Some(locator) = end.checked_sub(20)
        && bytes[locator..].starts_with(LOCATOR_64)
    {
        // The ZIP64 end record sits right before its locator, unless data was prepended.
        let at = locator.checked_sub(56)?;
        if !bytes[at..].starts_with(END_64) {
            return None;
        }
        total = number(bytes, at + 32, 8)?;
        size = number(bytes, at + 40, 8)?;
        start = number(bytes, at + 48, 8)?;
        directory_end = at;
    }
    // Data prepended to an archive (a self-extractor) shifts every offset by the same amount.
    let mut at = directory_end.checked_sub(offset(size)?)?;
    if at < offset(start)? {
        return None;
    }
    let mut entries = Vec::new();
    let mut encrypted = false;
    for _ in 0..total {
        if !bytes.get(at..)?.starts_with(RECORD) {
            return None;
        }
        let flags = number(bytes, at + 8, 2)?;
        let mut unpacked = number(bytes, at + 24, 4)?;
        let name_len = offset(number(bytes, at + 28, 2)?)?;
        let extra_len = offset(number(bytes, at + 30, 2)?)?;
        let comment_len = offset(number(bytes, at + 32, 2)?)?;
        let name_at = at + RECORD_LEN;
        let name = bytes.get(name_at..name_at + name_len)?;
        let extra = bytes.get(name_at + name_len..name_at + name_len + extra_len)?;
        if unpacked == u64::from(u32::MAX) {
            unpacked = zip64_size(extra).unwrap_or(unpacked);
        }
        let locked = flags & 1 != 0;
        encrypted |= locked;
        if entries.len() < limit {
            let name = String::from_utf8_lossy(name).into_owned();
            entries.push(Entry {
                folder: name.ends_with('/'),
                name,
                size: unpacked,
                encrypted: locked,
            });
        }
        at = name_at + name_len + extra_len + comment_len;
    }
    Some(Listing {
        entries,
        total,
        encrypted,
    })
}

/// The unpacked size in a ZIP64 extra field (id 1, the size first).
fn zip64_size(mut extra: &[u8]) -> Option<u64> {
    while extra.len() >= 4 {
        let id = number(extra, 0, 2)?;
        let len = offset(number(extra, 2, 2)?)?;
        if id == 1 {
            return number(extra, 4, 8);
        }
        extra = extra.get(4 + len..)?;
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A stored ZIP of `files`, built by hand: local headers, directory, end record.
    pub(crate) fn archive(files: &[(&str, &[u8])], flags: u16) -> Vec<u8> {
        let mut out = Vec::new();
        let mut directory = Vec::new();
        for (name, data) in files {
            let at = out.len() as u32;
            let size = (data.len() as u32).to_le_bytes();
            let name_len = (name.len() as u16).to_le_bytes();
            out.extend_from_slice(b"PK\x03\x04\x14\0");
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&[0; 10]);
            out.extend_from_slice(&size);
            out.extend_from_slice(&size);
            out.extend_from_slice(&name_len);
            out.extend_from_slice(&[0; 2]);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            directory.extend_from_slice(b"PK\x01\x02\x14\0\x14\0");
            directory.extend_from_slice(&flags.to_le_bytes());
            directory.extend_from_slice(&[0; 10]);
            directory.extend_from_slice(&size);
            directory.extend_from_slice(&size);
            directory.extend_from_slice(&name_len);
            directory.extend_from_slice(&[0; 12]);
            directory.extend_from_slice(&at.to_le_bytes());
            directory.extend_from_slice(name.as_bytes());
        }
        let start = out.len() as u32;
        let count = (files.len() as u16).to_le_bytes();
        out.extend_from_slice(&directory);
        out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
        out.extend_from_slice(&count);
        out.extend_from_slice(&count);
        out.extend_from_slice(&(directory.len() as u32).to_le_bytes());
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        out
    }

    #[test]
    fn lists_names_sizes_and_folders() {
        let zip = archive(&[("src/", b""), ("src/lib.rs", b"fn a() {}")], 0);
        let listing = list(&zip, 10).map(|l| (l.total, l.encrypted, l.entries));
        let entry = |name: &str, size, folder| Entry {
            name: name.to_owned(),
            size,
            folder,
            encrypted: false,
        };
        assert_eq!(
            listing,
            Some((
                2,
                false,
                vec![entry("src/", 0, true), entry("src/lib.rs", 9, false)]
            ))
        );
    }

    #[test]
    fn a_limit_keeps_the_count_and_encryption_is_reported() {
        let zip = archive(&[("a", b"1"), ("b", b"2")], 1);
        let listing = list(&zip, 1);
        assert_eq!(
            listing.map(|l| (l.entries.len(), l.total, l.encrypted)),
            Some((1, 2, true))
        );
    }

    #[test]
    fn a_zip64_end_record_is_followed() {
        let zip = archive(&[("a", b"1")], 0);
        let end = zip.len() - END_LEN;
        let field = |at: usize| number(&zip, end + at, 4).unwrap_or_default();
        let mut out = zip[..end].to_vec();
        out.extend_from_slice(END_64);
        out.extend_from_slice(&44_u64.to_le_bytes());
        out.extend_from_slice(&[0; 12]);
        out.extend_from_slice(&1_u64.to_le_bytes());
        out.extend_from_slice(&1_u64.to_le_bytes());
        out.extend_from_slice(&field(12).to_le_bytes());
        out.extend_from_slice(&field(16).to_le_bytes());
        out.extend_from_slice(LOCATOR_64);
        out.extend_from_slice(&[0; 16]);
        out.extend_from_slice(END);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&[0xff; 12]);
        out.extend_from_slice(&[0; 2]);
        assert_eq!(list(&out, 10).map(|l| l.total), Some(1));
    }

    #[test]
    fn a_cut_or_foreign_file_is_not_a_zip() {
        let zip = archive(&[("a", b"1")], 0);
        assert_eq!(list(&zip[..zip.len() - 1], 10), None);
        assert_eq!(list(&zip[..10], 10), None);
        assert_eq!(list(b"not a zip at all, but long enough", 10), None);
        let mut broken = zip.clone();
        let directory = broken.windows(4).position(|w| w == RECORD).unwrap_or(0);
        broken[directory] = 0;
        assert_eq!(list(&broken, 10), None);
    }
}
