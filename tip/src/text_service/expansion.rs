// SPDX-License-Identifier: GPL-3.0-or-later

use std::rc::Rc;

use chewing::input::keysym::{
    Keysym, SYM_DOWN, SYM_ESC, SYM_LEFT, SYM_PAGEDOWN, SYM_PAGEUP, SYM_RETURN, SYM_RIGHT,
    SYM_SPACE, SYM_UP,
};

const MAX_COLUMNS: usize = 9;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    Pass,
    Eat,
    Redraw,
    Select(usize),
    Collapse { forward: bool },
}

pub(super) fn page_keys(from: usize, to: usize) -> impl Iterator<Item = Keysym> {
    let key = if from < to { SYM_RIGHT } else { SYM_LEFT };
    std::iter::repeat_n(key, from.abs_diff(to))
}

// A snapshot shared with the renderer. Moving the cursor does not fetch or
// copy all the candidates again.
#[derive(Default, Clone)]
pub(super) struct Columns {
    items: Rc<[String]>,
    per_page: usize,
    pub first: usize,
}

impl Columns {
    pub fn visible(&self) -> impl Iterator<Item = &[String]> {
        self.items
            .chunks(self.per_page)
            .skip(self.first)
            .take(MAX_COLUMNS)
    }
}

#[derive(Default)]
pub(super) struct Expansion {
    columns: Columns,
    seen: Vec<bool>,
    expanded: bool,
    brake: Option<Keysym>,
    pub page: usize,
    pub row: usize,
}

impl Expansion {
    // Called only for vertical pages read from the editor. During expansion
    // the highlighted page can differ from the editor's current page.
    pub fn observe(&mut self, items: Vec<String>, per_page: usize, page: usize) {
        if per_page == 0 || page >= items.len().div_ceil(per_page) {
            *self = Self::default();
            return;
        }
        if self.columns.per_page != per_page || self.columns.items.as_ref() != items {
            self.seen = vec![false; items.len().div_ceil(per_page)];
            self.columns = Columns {
                items: items.into(),
                per_page,
                first: 0,
            };
            self.brake = None;
        }
        self.expanded = false;
        self.page = page;
        self.row = 0;
        self.seen[page] = true;
    }

    pub fn snapshot(&self) -> Option<Columns> {
        self.expanded.then(|| self.columns.clone())
    }

    pub fn current_items(&self) -> &[String] {
        let start = self.page * self.columns.per_page;
        &self.columns.items[start..(start + self.columns.per_page).min(self.columns.items.len())]
    }

    fn focus(&mut self, page: usize, row: usize) -> Action {
        self.page = page;
        self.row = row.min(self.current_items().len() - 1);
        self.seen[page] = true;
        self.columns.first = self
            .columns
            .first
            .clamp((page + 1).saturating_sub(MAX_COLUMNS), page);
        Action::Redraw
    }

    pub fn collapse(&mut self, forward: bool) -> Action {
        self.expanded = false;
        Action::Collapse { forward }
    }

    pub fn key(
        &mut self,
        key: Keysym,
        repeat: bool,
        vertical_row: usize,
        selection: Option<usize>,
    ) -> Action {
        if self.seen.is_empty() {
            return Action::Pass;
        }
        if self.brake == Some(key) {
            if repeat {
                return Action::Eat;
            }
            self.brake = None;
        }
        let rows = self.current_items().len();
        if !self.expanded {
            let (page, row) = match key {
                SYM_RIGHT if self.seen.len() == 1 => return Action::Eat,
                SYM_RIGHT => (self.page, vertical_row),
                SYM_DOWN if self.page == 1 && vertical_row + 1 == rows => {
                    let Some(next) = self.seen.iter().position(|seen| !seen) else {
                        return Action::Pass;
                    };
                    (next, 0)
                }
                _ => return Action::Pass,
            };
            self.brake = Some(key);
            self.expanded = true;
            self.columns.first = 0;
            return self.focus(page, row);
        }
        if let Some(row) = selection {
            return if row < rows {
                Action::Select(row)
            } else {
                Action::Eat
            };
        }
        match key {
            SYM_DOWN if self.row + 1 < rows => self.focus(self.page, self.row + 1),
            SYM_DOWN if self.page + 1 < self.seen.len() => self.focus(self.page + 1, 0),
            SYM_DOWN => self.collapse(true),
            SYM_UP if self.row > 0 => self.focus(self.page, self.row - 1),
            SYM_UP if self.page > 0 => self.focus(self.page - 1, self.columns.per_page - 1),
            SYM_UP | SYM_ESC => self.collapse(false),
            SYM_LEFT | SYM_PAGEUP if self.page == 0 => self.collapse(false),
            SYM_LEFT | SYM_PAGEUP => self.focus(self.page - 1, self.row),
            SYM_RIGHT | SYM_PAGEDOWN | SYM_SPACE => {
                if self.page + 1 == self.seen.len() {
                    Action::Eat
                } else {
                    self.focus(self.page + 1, self.row)
                }
            }
            SYM_RETURN => Action::Select(self.row),
            _ => self.collapse(true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chewing::input::keysym::{SYM_1, SYM_BACKSPACE, SYM_KP3};

    fn items(n: usize) -> Vec<String> {
        (0..n).map(|i| i.to_string()).collect()
    }

    fn vertical(n: usize, pages: &[usize]) -> Expansion {
        let mut state = Expansion::default();
        for &page in pages {
            state.observe(items(n), 9, page);
        }
        state
    }

    impl Expansion {
        fn press(&mut self, key: Keysym) -> Action {
            self.key(key, false, 0, None)
        }

        fn moved(&mut self, key: Keysym, page: usize, row: usize) {
            assert_eq!(self.press(key), Action::Redraw);
            assert_eq!((self.page, self.row), (page, row));
        }
    }

    #[test]
    fn down_only_opens_at_the_bottom_of_page_two_with_unseen_pages() {
        for (pages, row) in [
            (&[0][..], 8),
            (&[0, 1, 2], 8),
            (&[0, 1], 7),
            (&[0, 1, 2, 3, 1], 8),
        ] {
            let mut state = vertical(36, pages);
            assert_eq!(state.key(SYM_DOWN, false, row, None), Action::Pass);
            assert!(state.snapshot().is_none());
        }
        let mut two = vertical(13, &[0, 1]);
        assert_eq!(two.key(SYM_DOWN, false, 3, None), Action::Pass);
        let mut state = vertical(36, &[0, 1]);
        for key in [SYM_SPACE, SYM_LEFT, SYM_PAGEDOWN] {
            assert_eq!(state.key(key, false, 8, None), Action::Pass);
        }
        assert_eq!(state.key(SYM_DOWN, false, 8, None), Action::Redraw);
        assert_eq!((state.page, state.row), (2, 0));
        assert_eq!(state.press(SYM_ESC), Action::Collapse { forward: false });
        state.observe(items(36), 9, 1);
        assert_eq!(state.key(SYM_DOWN, false, 8, None), Action::Redraw);
        assert_eq!((state.page, state.row), (3, 0));
    }

    #[test]
    fn a_different_list_of_the_same_size_resets_visits() {
        let mut state = vertical(36, &[0, 1, 2, 3]);
        let mut changed = items(36);
        changed[35] = "詞".into();
        state.observe(changed.clone(), 9, 0);
        state.observe(changed, 9, 1);
        assert_eq!(state.key(SYM_DOWN, false, 8, None), Action::Redraw);
        assert_eq!((state.page, state.row), (2, 0));
    }

    #[test]
    fn vertical_motion_crosses_columns_and_only_forwards_the_last_down() {
        let mut state = vertical(19, &[0]);
        assert_eq!(state.key(SYM_RIGHT, false, 8, None), Action::Redraw);
        state.moved(SYM_DOWN, 1, 0);
        state.moved(SYM_UP, 0, 8);
        state.moved(SYM_RIGHT, 1, 8);
        state.moved(SYM_DOWN, 2, 0);
        assert_eq!(state.press(SYM_DOWN), Action::Collapse { forward: true });
        assert_eq!((state.page, state.row), (2, 0));
        let mut state = vertical(19, &[0]);
        state.moved(SYM_RIGHT, 0, 0);
        assert_eq!(state.press(SYM_UP), Action::Collapse { forward: false });
    }

    #[test]
    fn horizontal_motion_clamps_to_short_pages_and_preserves_row_on_close() {
        assert_eq!(vertical(9, &[0]).press(SYM_RIGHT), Action::Eat);
        let mut state = vertical(20, &[0]);
        assert_eq!(state.key(SYM_RIGHT, false, 3, None), Action::Redraw);
        assert_eq!((state.page, state.row), (0, 3));
        state.moved(SYM_RIGHT, 1, 3);
        state.moved(SYM_SPACE, 2, 1);
        assert_eq!(state.press(SYM_RIGHT), Action::Eat);
        state.moved(SYM_PAGEUP, 1, 1);
        state.moved(SYM_PAGEDOWN, 2, 1);
        state.moved(SYM_LEFT, 1, 1);
        state.moved(SYM_LEFT, 0, 1);
        assert_eq!(state.press(SYM_LEFT), Action::Collapse { forward: false });
        assert_eq!((state.page, state.row), (0, 1));
        assert!(state.snapshot().is_none());
    }

    #[test]
    fn escape_and_page_up_keep_the_highlight_and_do_not_cancel_selection() {
        let mut state = vertical(29, &[0, 1, 2]);
        assert_eq!(state.key(SYM_RIGHT, false, 6, None), Action::Redraw);
        assert_eq!(state.press(SYM_ESC), Action::Collapse { forward: false });
        assert_eq!((state.page, state.row), (2, 6));
        assert_eq!(state.key(SYM_RIGHT, false, 6, None), Action::Redraw);
        state.moved(SYM_PAGEUP, 1, 6);
        state.moved(SYM_PAGEUP, 0, 6);
        assert_eq!(state.press(SYM_PAGEUP), Action::Collapse { forward: false });
        assert_eq!((state.page, state.row), (0, 6));
    }

    #[test]
    fn selection_uses_the_focused_column_and_checks_its_length() {
        let mut state = vertical(21, &[0, 1]);
        assert_eq!(state.key(SYM_DOWN, false, 8, None), Action::Redraw);
        state.moved(SYM_DOWN, 2, 1);
        assert_eq!(state.press(SYM_RETURN), Action::Select(1));
        assert_eq!(state.key(SYM_1, false, 0, Some(0)), Action::Select(0));
        assert_eq!(state.key(SYM_KP3, false, 0, Some(2)), Action::Select(2));
        assert_eq!(state.key(SYM_1, false, 0, Some(3)), Action::Eat);
        assert_eq!((state.page, state.row), (2, 1));
        assert_eq!(
            state.press(SYM_BACKSPACE),
            Action::Collapse { forward: true }
        );
    }

    #[test]
    fn only_the_opening_key_is_braked_until_pressed_again() {
        for key in [SYM_RIGHT, SYM_DOWN] {
            let mut state = vertical(36, &[0, 1]);
            assert_eq!(state.key(key, true, 8, None), Action::Redraw);
            let pos = (state.page, state.row);
            for _ in 0..3 {
                assert_eq!(state.key(key, true, 0, None), Action::Eat);
                assert_eq!((state.page, state.row), pos);
            }
            assert_eq!(state.press(key), Action::Redraw);
            assert_ne!((state.page, state.row), pos);
            assert_eq!(state.key(key, true, 0, None), Action::Redraw);
        }
    }

    #[test]
    fn visible_range_tracks_the_cursor_in_both_directions() {
        let mut state = vertical(108, &[0, 8]);
        state.moved(SYM_RIGHT, 8, 0);
        assert_eq!(state.snapshot().unwrap().first, 0);
        state.moved(SYM_RIGHT, 9, 0);
        let columns = state.snapshot().unwrap();
        assert_eq!(columns.first, 1);
        assert_eq!(columns.visible().count(), 9);
        assert_eq!(columns.visible().last().unwrap()[0], "81");
        for page in (0..9).rev() {
            state.moved(SYM_LEFT, page, 0);
            assert_eq!(state.snapshot().unwrap().first, page.min(1));
        }
    }

    #[test]
    fn alignment_uses_the_exact_page_difference_without_wrapping() {
        assert_eq!(page_keys(0, 3).collect::<Vec<_>>(), [SYM_RIGHT; 3]);
        assert_eq!(page_keys(3, 1).collect::<Vec<_>>(), [SYM_LEFT; 2]);
        assert_eq!(page_keys(2, 2).count(), 0);
    }
}
