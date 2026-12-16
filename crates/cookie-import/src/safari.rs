//! Safari's `Cookies.binarycookies`, read into memory. macOS keeps it behind Full Disk Access.
//!
//! The file is `cook`, a big-endian page count and page sizes, then the pages. A page is a
//! `00 00 01 00` header, a little-endian cookie count and offsets, then the cookies. A cookie is
//! little-endian: its size, a version, flags (1 secure, 4 HTTP-only), a port flag, the offsets of
//! its domain, name, path, value and comment (from the cookie's start, NUL-terminated), the
//! comment URL's offset, then its expiry and creation as seconds since 2001 (f64).

use std::path::Path;

use crate::{Cookie, Error, Platform};

/// Seconds from the Unix epoch to 2001-01-01, Apple's reference date.
const MAC_EPOCH: f64 = 978_307_200.0;

/// Every cookie in the store at `path`.
pub(crate) fn read(path: &Path, platform: Platform) -> Result<Vec<Cookie>, Error> {
    let bytes = std::fs::read(path).map_err(|source| {
        // Safari's file is only ever behind Full Disk Access, whatever `platform` says.
        if source.kind() == std::io::ErrorKind::PermissionDenied {
            Error::FullDiskAccess {
                path: path.to_path_buf(),
            }
        } else {
            Error::io(path, source, platform)
        }
    })?;
    parse(&bytes).map_err(|reason| Error::Format {
        browser: "Safari",
        reason,
    })
}

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn slice(&self, at: usize, len: usize) -> Result<&[u8], String> {
        at.checked_add(len)
            .and_then(|end| self.0.get(at..end))
            .ok_or_else(|| format!("truncated at byte {at}"))
    }

    fn array<const N: usize>(&self, at: usize) -> Result<[u8; N], String> {
        let mut out = [0; N];
        out.copy_from_slice(self.slice(at, N)?);
        Ok(out)
    }

    fn be_u32(&self, at: usize) -> Result<usize, String> {
        Ok(u32::from_be_bytes(self.array(at)?) as usize)
    }

    fn le_u32(&self, at: usize) -> Result<usize, String> {
        Ok(u32::from_le_bytes(self.array(at)?) as usize)
    }

    fn le_f64(&self, at: usize) -> Result<f64, String> {
        Ok(f64::from_le_bytes(self.array(at)?))
    }

    fn c_str(&self, at: usize) -> Result<String, String> {
        let rest = self
            .0
            .get(at..)
            .ok_or_else(|| format!("no string at byte {at}"))?;
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| format!("unterminated string at byte {at}"))?;
        String::from_utf8(rest[..end].to_vec()).map_err(|err| err.to_string())
    }
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Vec<Cookie>, String> {
    let file = Bytes(bytes);
    if file.slice(0, 4)? != b"cook" {
        return Err("no `cook` signature".to_owned());
    }
    let pages = file.be_u32(4)?;
    let mut page_at = 8usize
        .checked_add(pages.checked_mul(4).ok_or("too many pages")?)
        .ok_or("too many pages")?;
    let mut out = Vec::new();
    for index in 0..pages {
        let size = file.be_u32(8 + index * 4)?;
        let page = Bytes(file.slice(page_at, size)?);
        page_at += size;
        if page.slice(0, 4)? != [0, 0, 1, 0] {
            return Err(format!("page {index} has no page header"));
        }
        let count = page.le_u32(4)?;
        for cookie in 0..count {
            let at = page.le_u32(8 + cookie * 4)?;
            let len = page.le_u32(at)?;
            out.push(parse_cookie(&Bytes(page.slice(at, len)?))?);
        }
    }
    Ok(out)
}

fn parse_cookie(cookie: &Bytes<'_>) -> Result<Cookie, String> {
    let flags = cookie.le_u32(8)?;
    let expiry = cookie.le_f64(40)?;
    Ok(Cookie {
        domain: cookie.c_str(cookie.le_u32(16)?)?,
        name: cookie.c_str(cookie.le_u32(20)?)?,
        path: cookie.c_str(cookie.le_u32(24)?)?,
        value: cookie.c_str(cookie.le_u32(28)?)?,
        expires: (expiry > 0.0).then_some(expiry + MAC_EPOCH),
        secure: flags & 1 != 0,
        http_only: flags & 4 != 0,
        same_site: None,
    })
}
