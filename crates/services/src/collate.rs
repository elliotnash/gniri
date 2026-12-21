// SPDX-License-Identifier: GPL-3.0-or-later

use std::cmp::Ordering;

/// Orders names for a list, as near to the locale's rules as goes without
/// the Unicode collation tables: case matters only between otherwise equal
/// names, lower case first. Accented letters come after "z".
pub fn collate(one: &str, two: &str) -> Ordering {
    one.to_lowercase()
        .cmp(&two.to_lowercase())
        .then_with(|| two.cmp(one))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_only_decides_between_names_that_are_equal_without_it() {
        let mut names = ["Mouse", "zebra", "mouse 2", "Alpha", "mouse", "beta"];
        names.sort_by(|one, two| collate(one, two));
        assert_eq!(
            names,
            ["Alpha", "beta", "mouse", "Mouse", "mouse 2", "zebra"]
        );
    }
}
