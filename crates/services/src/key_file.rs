// SPDX-License-Identifier: GPL-3.0-or-later

//! Key files: what desktop entries and search providers are written in.

/// The entries of a key file: each one's group, key and value.
pub fn entries(text: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    let mut group = "";
    text.lines().map(str::trim).filter_map(move |line| {
        if let Some(header) = line.strip_prefix('[') {
            group = header.strip_suffix(']').unwrap_or_default();
            return None;
        }
        let (key, value) = line.split_once('=').filter(|_| !line.starts_with('#'))?;
        Some((group, key.trim(), value.trim()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_know_their_group() {
        let text =
            "stray=1\n[One]\n# a=b\n a = b = c \nName[de]=X\nno entry\n\n[Two]\na=\n[Broken\na=2";
        assert_eq!(
            entries(text).collect::<Vec<_>>(),
            [
                ("", "stray", "1"),
                ("One", "a", "b = c"),
                ("One", "Name[de]", "X"),
                ("Two", "a", ""),
                ("", "a", "2"),
            ]
        );
    }
}
