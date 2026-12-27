//! Simplifies Windows verbatim (`\\?\`) UTF-16 paths when safe.
//!
//! Kept free of crate-internal imports so `src/platform/windows.rs` stays
//! self-contained when `tests/windows_cli.rs` includes it directly.

/// Simplifies a Windows verbatim path (`\\?\C:\...` or `\\?\UNC\server\share\...`)
/// to a standard Win32 path when doing so preserves its meaning and stays within
/// `MAX_PATH`. Keeping `\\?\` on `tab.base_dir` disables Win32 normalization for
/// joined Markdown relative paths (`sub/img.png`, `../doc.md`) and breaks
/// `ShellExecuteW`.
pub(crate) fn simplify_windows_verbatim(units: &[u16]) -> Option<Vec<u16>> {
    const VERBATIM: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    let rest = units.strip_prefix(&VERBATIM)?;
    if rest.contains(&0) {
        return None;
    }
    let ascii_lower = |u: u16| {
        u8::try_from(u)
            .ok()
            .filter(u8::is_ascii)
            .map(|b| b.to_ascii_lowercase())
    };
    let (candidate, tail) = if rest.len() > 4
        && ascii_lower(rest[0]) == Some(b'u')
        && ascii_lower(rest[1]) == Some(b'n')
        && ascii_lower(rest[2]) == Some(b'c')
        && rest[3] == b'\\' as u16
    {
        let unc = &rest[4..];
        let slash = unc.iter().position(|&u| u == b'\\' as u16)?;
        let server = &unc[..slash];
        let after_server = &unc[slash + 1..];
        if server.is_empty()
            || server.contains(&(b'/' as u16))
            || matches!(server[0], x if x == b'?' as u16 || x == b'.' as u16)
            || after_server.is_empty()
            || after_server[0] == b'\\' as u16
        {
            return None;
        }
        let mut out = Vec::with_capacity(unc.len() + 2);
        out.extend_from_slice(&[b'\\' as u16, b'\\' as u16]);
        out.extend_from_slice(unc);
        (out, after_server)
    } else if rest.len() >= 3
        && u8::try_from(rest[0])
            .ok()
            .is_some_and(|b| b.is_ascii_alphabetic())
        && rest[1] == b':' as u16
        && rest[2] == b'\\' as u16
    {
        (rest.to_vec(), &rest[3..])
    } else {
        return None;
    };

    // Win32 MAX_PATH is 260 UTF-16 code units including the trailing NUL.
    if candidate.len() >= 260 {
        return None;
    }

    if !tail.is_empty() {
        let mut comps = tail.split(|&u| u == b'\\' as u16).peekable();
        while let Some(comp) = comps.next() {
            if comp.is_empty() {
                if comps.peek().is_some() {
                    return None;
                }
                continue;
            }
            if comp.contains(&(b'/' as u16))
                || matches!(*comp.last().unwrap(), x if x == b' ' as u16 || x == b'.' as u16)
                || is_reserved_windows_name(comp)
            {
                return None;
            }
        }
    }
    Some(candidate)
}

fn is_reserved_windows_name(comp: &[u16]) -> bool {
    let stem = comp
        .split(|&u| u == b'.' as u16 || u == b':' as u16)
        .next()
        .unwrap_or(comp);
    let end = stem
        .iter()
        .rposition(|&u| u != b' ' as u16)
        .map_or(0, |i| i + 1);
    let stem = &stem[..end];
    if !(3..=4).contains(&stem.len()) {
        return false;
    }
    let mut prefix = [0u8; 3];
    for (dst, &u) in prefix.iter_mut().zip(&stem[..3]) {
        let Ok(b) = u8::try_from(u) else {
            return false;
        };
        if !b.is_ascii() {
            return false;
        }
        *dst = b.to_ascii_lowercase();
    }
    if stem.len() == 3 {
        return matches!(&prefix, b"con" | b"prn" | b"aux" | b"nul");
    }
    matches!(&prefix, b"com" | b"lpt") && matches!(stem[3], 0x31..=0x39 | 0x00B9 | 0x00B2 | 0x00B3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_verbatim_simplification() {
        let simp = |s: &str| {
            let units: Vec<u16> = s.encode_utf16().collect();
            simplify_windows_verbatim(&units).map(|u| String::from_utf16(&u).unwrap())
        };
        assert_eq!(
            simp(r"\\?\C:\docs\README.md").as_deref(),
            Some(r"C:\docs\README.md")
        );
        assert_eq!(simp(r"\\?\C:\").as_deref(), Some(r"C:\"));
        assert_eq!(simp(r"\\?\C:\docs\").as_deref(), Some(r"C:\docs\"));
        assert_eq!(
            simp(r"\\?\UNC\server\share\docs\README.md").as_deref(),
            Some(r"\\server\share\docs\README.md")
        );
        assert_eq!(
            simp(r"\\?\unc\server\share").as_deref(),
            Some(r"\\server\share")
        );
        assert_eq!(
            simp(r"\\?\C:\docs\console.md").as_deref(),
            Some(r"C:\docs\console.md")
        );
        assert_eq!(
            simp(r"\\?\C:\docs\com0.md").as_deref(),
            Some(r"C:\docs\com0.md")
        );
        assert_eq!(
            simp(r"\\?\C:\docs\com10.md").as_deref(),
            Some(r"C:\docs\com10.md")
        );
        assert_eq!(
            simp(r"\\?\C:\docs\a.nul").as_deref(),
            Some(r"C:\docs\a.nul")
        );

        // Unpaired UTF-16 surrogates in filenames survive simplification.
        let mut surrogate: Vec<u16> = r"\\?\C:\docs\".encode_utf16().collect();
        surrogate.extend_from_slice(&[0xD800, b'.' as u16, b'm' as u16, b'd' as u16]);
        let mut expected: Vec<u16> = r"C:\docs\".encode_utf16().collect();
        expected.extend_from_slice(&[0xD800, b'.' as u16, b'm' as u16, b'd' as u16]);
        assert_eq!(simplify_windows_verbatim(&surrogate), Some(expected));

        // Non-verbatim, device/volume, malformed, or unsafe verbatim paths are preserved.
        let long_path = format!(r"\\?\C:\{}", "a".repeat(257));
        assert_eq!(long_path.encode_utf16().count() - 4, 260);
        for kept in [
            r"C:\docs\README.md",
            r"\\server\share\a.md",
            r"\\?\C:",
            r"\\?\C:relative\a.md",
            r"\\?\Volume{1234}\foo",
            r"\\?\GLOBALROOT\Device\Harddisk0",
            r"\\?\UNC\server",
            r"\\?\UNC\server\",
            r"\\?\UNC\\share",
            r"\\?\UNC\.server\share",
            r"\\?\C:\docs\a\\b.md",
            r"\\?\C:\docs\.\a.md",
            r"\\?\C:\docs\..\a.md",
            r"\\?\C:\docs\sub/a.md",
            r"\\?\C:\docs\trailing.",
            r"\\?\C:\docs\trailing ",
            r"\\?\C:\docs\CON",
            r"\\?\C:\docs\NUL.txt",
            r"\\?\C:\docs\CON .txt",
            r"\\?\C:\docs\CON:stream",
            r"\\?\C:\docs\NUL:$DATA",
            r"\\?\C:\docs\com1.md",
            r"\\?\C:\docs\LPT9",
            "\\\\?\\C:\\docs\\COM\u{00B9}",
            "\\\\?\\C:\\docs\\LPT\u{00B2}.txt",
            "\\\\?\\C:\\docs\\a\0b.md",
            long_path.as_str(),
        ] {
            assert_eq!(simp(kept), None, "{kept}");
        }
        // Exactly 259 UTF-16 code units still fits MAX_PATH (260 with NUL).
        let max_fit = format!(r"\\?\C:\{}", "a".repeat(256));
        assert!(simp(&max_fit).is_some());
    }
}
