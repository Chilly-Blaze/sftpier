//! Sort the view, never the server snapshot or saved connection order.
use super::App;
use crate::win::{selected, sort_indicator};
use std::cmp::Ordering;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) enum Sort {
    #[default]
    Original,
    Ascending(usize),
    Descending(usize),
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Key {
    Text(String),
    Number(u64),
    Missing,
}

impl From<Option<u64>> for Key {
    fn from(value: Option<u64>) -> Self {
        value.map_or(Self::Missing, Self::Number)
    }
}

impl Sort {
    fn next(self, column: usize) -> Self {
        match self {
            Self::Ascending(i) if i == column => Self::Descending(i),
            Self::Descending(i) if i == column => Self::Original,
            _ => Self::Ascending(column),
        }
    }

    fn compare(self, a: &Key, b: &Key) -> Ordering {
        // Dashes are always below real values, including a zero-byte file.
        if matches!(self, Self::Descending(_)) && *a != Key::Missing && *b != Key::Missing {
            b.cmp(a)
        } else {
            a.cmp(b)
        }
    }

    pub(super) fn arrange(self, rows: &mut [usize], key: impl Fn(usize, usize) -> Key) {
        let (Self::Ascending(column) | Self::Descending(column)) = self else {
            return;
        };
        // Fold Unicode only once per displayed name. Equal keys keep the
        // original order even when toggling between different columns.
        let mut keys: Vec<_> = rows.iter().map(|&i| (i, key(column, i))).collect();
        keys.sort_unstable_by(|(i, a), (j, b)| self.compare(a, b).then(i.cmp(j)));
        for (row, (index, _)) in rows.iter_mut().zip(keys) {
            *row = index;
        }
    }
}

impl App {
    pub(super) unsafe fn sort_by_column(&mut self, column: i32) {
        if !(0..3).contains(&column) || self.drag.outgoing() {
            return;
        }
        self.sort = self.sort.next(column as usize);
        let list = self.controls.list;
        let indicator = match self.sort {
            Sort::Original => None,
            Sort::Ascending(i) => Some((i, true)),
            Sort::Descending(i) => Some((i, false)),
        };
        sort_indicator(list, indicator);
        if self.directory.is_some() {
            let selection = selected(list)
                .into_iter()
                .filter_map(|i| self.rows.index(i))
                .collect();
            self.render_entries();
            self.rows.restore(list, selection);
        } else {
            self.populate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn third_click_restores_the_snapshot_and_new_columns_start_ascending() {
        let mut sort = Sort::Original;
        let values = ["目录", "b.TXT", "A.txt", "a.TXT"];
        for expected in [[2, 3, 1, 0], [0, 1, 2, 3], [0, 1, 2, 3]] {
            sort = sort.next(0);
            let mut rows = [0, 1, 2, 3];
            sort.arrange(&mut rows, |_, i| Key::Text(values[i].to_lowercase()));
            assert_eq!(rows, expected);
        }
        assert_eq!(sort, Sort::Original);
        assert_eq!(sort.next(0).next(1), Sort::Ascending(1));
        assert_eq!(sort.next(2).next(2).next(0), Sort::Ascending(0));
    }

    #[test]
    fn numeric_keys_sort_filtered_indices_without_reversing_ties_or_missing_values() {
        let values = [None, Some(1000), Some(0), None, Some(9), Some(9)];
        for (sort, expected) in [
            (Sort::Ascending(1), [2, 4, 5, 1, 3]),
            (Sort::Descending(1), [1, 4, 5, 2, 3]),
            (Sort::Original, [1, 2, 3, 4, 5]),
        ] {
            let mut rows = [1, 2, 3, 4, 5];
            sort.arrange(&mut rows, |_, i| values[i].into());
            assert_eq!(rows, expected);
        }
    }
}
