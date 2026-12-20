// SPDX-License-Identifier: GPL-3.0-or-later

use super::Section;
use super::results::Target;

/// A key that moves the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Along the applications.
    Back,
    Forward,
    Up,
    Down,
    /// Ctrl+Up: to the header before.
    PreviousSection,
    /// Ctrl+Down: to the header after.
    NextSection,
}

/// What Enter takes with nothing chosen: the first target that is not a
/// header.
pub fn first(targets: &[Target]) -> Option<usize> {
    targets
        .iter()
        .position(|target| !matches!(target, Target::Header(_)))
}

/// What Enter takes: `selected`, while it is among `targets`, or else the
/// first.
pub fn chosen(targets: &[Target], selected: Option<&Target>) -> Option<usize> {
    selected
        .and_then(|selected| targets.iter().position(|target| target == selected))
        .or_else(|| first(targets))
}

/// Where `step` takes the selection among `targets`, whose applications
/// come first, in rows of `columns`. Nothing chosen is the first target,
/// and a step goes on from there.
pub fn step(
    targets: &[Target],
    columns: usize,
    selected: Option<usize>,
    step: Step,
) -> Option<usize> {
    let columns = columns.max(1);
    let current = selected
        .filter(|selected| *selected < targets.len())
        .or_else(|| first(targets))?;
    let apps = targets
        .iter()
        .take_while(|target| matches!(target, Target::App(_)))
        .count();
    let header = |index: usize| matches!(targets[index], Target::Header(_));
    // The next target that is no header, after or before `from`.
    let after = |from: usize| (from + 1..targets.len()).find(|index| !header(*index));
    let before = |from: usize| (0..from).rev().find(|index| !header(*index));
    let in_grid = current < apps;
    let (row, column) = (current / columns, current % columns);
    Some(match step {
        Step::Back if in_grid && column > 0 => current - 1,
        Step::Forward if in_grid && column + 1 < columns && current + 1 < apps => current + 1,
        Step::Back | Step::Forward => current,
        Step::Down if in_grid && current + columns < apps => current + columns,
        // Down from the last row of the applications: under them.
        Step::Down if in_grid => (apps..targets.len())
            .find(|index| !header(*index))
            .unwrap_or(current),
        Step::Down => after(current).unwrap_or(current),
        Step::Up if in_grid => {
            if row > 0 {
                current - columns
            } else {
                current
            }
        }
        // Up into the applications: the start of their last row.
        Step::Up => match before(current) {
            Some(previous) if previous < apps => (apps - 1) / columns * columns,
            Some(previous) => previous,
            None => current,
        },
        Step::NextSection => (current + 1..targets.len())
            .find(|index| header(*index))
            .unwrap_or(current),
        Step::PreviousSection => (0..current)
            .rev()
            .find(|index| header(*index))
            .unwrap_or(current),
    })
}

/// The section `targets[index]` is in: that of the header before it, if
/// there is one between it and anything that is in no section.
pub fn section_of(targets: &[Target], index: usize) -> Option<Section> {
    for target in targets[..=index.min(targets.len().checked_sub(1)?)]
        .iter()
        .rev()
    {
        match target {
            Target::Header(section) => return Some(section.clone()),
            Target::Window(_)
            | Target::Place(_)
            | Target::Result { .. }
            | Target::Session(_)
            | Target::Resume(_)
            | Target::NewSession { .. } => {}
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quick_search::actions::Action;

    fn sample() -> Vec<Target> {
        let app = |id: &str| Target::App(id.to_owned());
        let result = |id: &str| Target::Result {
            provider: "files".to_owned(),
            result: id.to_owned(),
        };
        vec![
            app("a"),
            app("b"),
            app("c"),
            Target::Action(Action::LockScreen),
            Target::Header(Section::Windows),
            Target::Window(7),
            Target::Header(Section::Provider("files".to_owned())),
            result("x"),
            result("y"),
            Target::Web,
        ]
    }

    #[test]
    fn arrows_go_along_the_applications_and_down_the_rest_past_the_headers() {
        let targets = sample();
        let go = |selected, to| step(&targets, 6, selected, to);
        assert_eq!(go(None, Step::Forward), Some(1));
        assert_eq!(go(Some(2), Step::Forward), Some(2), "end of the row");
        assert_eq!(go(Some(0), Step::Back), Some(0));
        assert_eq!(go(Some(1), Step::Down), Some(3));
        assert_eq!(go(Some(3), Step::Down), Some(5), "over the header");
        assert_eq!(go(Some(5), Step::Down), Some(7));
        assert_eq!(go(Some(9), Step::Down), Some(9));
        assert_eq!(go(Some(7), Step::Up), Some(5));
        assert_eq!(go(Some(3), Step::Up), Some(0), "back to the row");
        assert_eq!(go(Some(0), Step::Up), Some(0));
        assert_eq!(go(Some(5), Step::Back), Some(5));
        assert_eq!(step(&[], 6, None, Step::Down), None);
    }

    #[test]
    fn ctrl_and_the_arrows_go_from_header_to_header() {
        let targets = sample();
        let go = |selected, to| step(&targets, 6, selected, to);
        assert_eq!(go(None, Step::NextSection), Some(4));
        assert_eq!(go(Some(4), Step::NextSection), Some(6));
        assert_eq!(go(Some(6), Step::NextSection), Some(6));
        assert_eq!(go(Some(8), Step::PreviousSection), Some(6), "its own");
        assert_eq!(go(Some(6), Step::PreviousSection), Some(4));
        assert_eq!(go(Some(4), Step::PreviousSection), Some(4));
        // Down from a header is its first row; up, what is above it.
        assert_eq!(go(Some(6), Step::Down), Some(7));
        assert_eq!(go(Some(4), Step::Up), Some(3));
        assert_eq!(
            section_of(&targets, 8),
            Some(Section::Provider("files".to_owned()))
        );
        assert_eq!(section_of(&targets, 5), Some(Section::Windows));
        assert_eq!(section_of(&targets, 3), None);
        assert_eq!(section_of(&targets, 9), None);
    }

    #[test]
    fn the_applications_wrap_in_rows_under_their_filter() {
        let app = |id: usize| Target::App(id.to_string());
        let targets: Vec<Target> = (0..7).map(app).collect();
        let go = |selected, to| step(&targets, 3, selected, to);
        assert_eq!(go(Some(1), Step::Down), Some(4));
        assert_eq!(
            go(Some(4), Step::Down),
            Some(4),
            "nothing under 4 in the last row"
        );
        assert_eq!(go(Some(5), Step::Forward), Some(5), "end of a row");
        assert_eq!(go(Some(6), Step::Up), Some(3));
        assert_eq!(go(Some(5), Step::Down), Some(5));
        assert_eq!(first(&targets), Some(0));
        assert_eq!(
            first(&[Target::Header(Section::Windows), Target::Window(1)]),
            Some(1)
        );
    }

    #[test]
    fn what_the_keys_chose_stays_chosen_wherever_it_moves() {
        let mut targets = sample();
        let chose = Target::Window(7);
        assert_eq!(chosen(&targets, Some(&chose)), Some(5));
        targets.insert(3, Target::Action(Action::Suspend));
        assert_eq!(chosen(&targets, Some(&chose)), Some(6));
        targets.retain(|target| *target != chose);
        assert_eq!(chosen(&targets, Some(&chose)), Some(0), "then the first");
        assert_eq!(chosen(&targets, None), Some(0));
    }
}
