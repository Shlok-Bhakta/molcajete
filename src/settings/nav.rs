//! Moving through the rows of a section: which rows take focus, where a
//! move goes, and how far the list scrolls to keep the focused row in view.
//! Kept apart from drawing so it can be tested.

/// The part of a row that matters for moving: whether it takes focus, and
/// how tall it is (1080p units).
pub trait Place {
    fn focusable(&self) -> bool;
    fn height(&self) -> f32;
}

/// The first row that takes focus.
pub fn first(rows: &[impl Place]) -> Option<usize> {
    rows.iter().position(Place::focusable)
}

/// The next row that takes focus from `from`, going down (`down`) or up.
/// `None` at the end: the move goes nowhere.
pub fn step(rows: &[impl Place], from: usize, down: bool) -> Option<usize> {
    if down {
        (from + 1..rows.len()).find(|&index| rows[index].focusable())
    } else {
        (0..from.min(rows.len())).rev().find(|&index| rows[index].focusable())
    }
}

/// Where focus belongs after the rows changed: the row that had it, found by
/// `same`, else the nearest row that takes focus at or above where it was
/// (a network that went out of range hands focus to the one above it).
pub fn settle<R: Place>(rows: &[R], was: usize, same: impl Fn(&R) -> bool) -> Option<usize> {
    if let Some(index) = rows.iter().position(|row| row.focusable() && same(row)) {
        return Some(index);
    }
    let at = was.min(rows.len().saturating_sub(1));
    (0..=at).rev().find(|&index| rows.get(index).is_some_and(Place::focusable)).or_else(|| first(rows))
}

/// The top of the list on screen, so the focused row (and a little of the
/// next) is in view, moving as little as possible from `scroll`. `gap` is
/// the space between rows, `room` the height of the view.
pub fn scroll_to(rows: &[impl Place], focus: usize, scroll: f32, gap: f32, room: f32) -> f32 {
    let top: f32 = rows[..focus.min(rows.len())].iter().map(|row| row.height() + gap).sum();
    let Some(row) = rows.get(focus) else { return 0. };
    let total: f32 = rows.iter().map(|row| row.height() + gap).sum::<f32>() - gap;
    // The next row shows too, so focus never sits on the bottom edge and it
    // is plain there is more.
    let peek = rows.get(focus + 1).map_or(0., |next| next.height() + gap);
    let bottom = top + row.height() + peek;
    let mut scroll = scroll;
    if bottom - scroll > room {
        scroll = bottom - room;
    }
    if top < scroll {
        scroll = top;
    }
    // The first focusable row sits at the top: headings above it show too.
    if rows[..focus].iter().all(|row| !row.focusable()) {
        scroll = 0.;
    }
    scroll.clamp(0., (total - room).max(0.))
}

/// How much of a row `top` down a list with `room` for its rows is seen: all
/// of it inside, less as it goes past either end, and nothing once a third of
/// it is out.
pub fn shown(top: f32, height: f32, room: f32) -> f32 {
    let out = (-top).max(top + height - room).max(0.);
    (1. - 3. * out / height.max(1.)).clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug)]
    struct R(bool, f32);

    impl Place for R {
        fn focusable(&self) -> bool {
            self.0
        }
        fn height(&self) -> f32 {
            self.1
        }
    }

    const ROWS: [R; 6] = [R(false, 60.), R(true, 80.), R(true, 80.), R(false, 60.), R(true, 80.), R(false, 200.)];

    #[test]
    fn first_skips_headings() {
        assert_eq!(first(&ROWS), Some(1));
        assert_eq!(first(&[R(false, 1.)]), None);
        assert_eq!(first(&[] as &[R]), None);
    }

    #[test]
    fn steps_skip_rows_that_take_no_focus() {
        assert_eq!(step(&ROWS, 1, true), Some(2));
        assert_eq!(step(&ROWS, 2, true), Some(4));
        assert_eq!(step(&ROWS, 4, false), Some(2));
        // The ends: nothing to go to.
        assert_eq!(step(&ROWS, 4, true), None);
        assert_eq!(step(&ROWS, 1, false), None);
        assert_eq!(step(&[] as &[R], 0, true), None);
    }

    #[test]
    fn focus_follows_its_row_when_rows_change() {
        let names = ["head", "a", "b", "head", "c", "graph"];
        let rows: Vec<(R, &str)> = ROWS.iter().copied().zip(names).collect();
        struct Named<'a>(R, &'a str);
        impl Place for Named<'_> {
            fn focusable(&self) -> bool {
                self.0.focusable()
            }
            fn height(&self) -> f32 {
                self.0.height()
            }
        }
        let rows: Vec<Named> = rows.into_iter().map(|(r, n)| Named(r, n)).collect();
        // "c" moved: focus goes with it.
        assert_eq!(settle(&rows, 2, |row| row.1 == "c"), Some(4));
        // "x" is gone: the nearest focusable row at or above where it was.
        assert_eq!(settle(&rows, 3, |row| row.1 == "x"), Some(2));
        assert_eq!(settle(&rows, 0, |row| row.1 == "x"), Some(1));
        // Past the end, after the list got shorter.
        assert_eq!(settle(&rows, 40, |row| row.1 == "x"), Some(4));
        let empty: Vec<Named> = Vec::new();
        assert_eq!(settle(&empty, 3, |_| true), None);
    }

    #[test]
    fn scroll_keeps_the_focused_row_in_view() {
        // Tall list: twenty rows of 80 with gaps of 10 in a view of 400.
        let rows = [R(true, 80.); 20];
        assert_eq!(scroll_to(&rows, 0, 0., 10., 400.), 0.);
        // Row 4 ends at 4 * 90 + 80 = 440, and the next row after it at 530.
        assert_eq!(scroll_to(&rows, 4, 0., 10., 400.), 130.);
        // Going back up shows the row at the top.
        assert_eq!(scroll_to(&rows, 2, 300., 10., 400.), 180.);
        // A row already in view leaves the scroll alone.
        assert_eq!(scroll_to(&rows, 3, 100., 10., 400.), 100.);
        // Never past the end.
        assert_eq!(scroll_to(&rows, 19, 0., 10., 400.), 20. * 90. - 10. - 400.);
        // A short list never scrolls.
        assert_eq!(scroll_to(&rows[..3], 2, 50., 10., 400.), 0.);
    }

    #[test]
    fn headings_above_the_first_row_stay_in_view() {
        let rows = [R(false, 300.), R(false, 300.), R(true, 80.), R(true, 80.)];
        assert_eq!(scroll_to(&rows, 2, 500., 0., 400.), 0.);
    }

    #[test]
    fn a_row_fades_as_it_leaves_the_list() {
        assert_eq!(shown(0., 90., 700.), 1.);
        assert_eq!(shown(610., 90., 700.), 1.);
        assert!((shown(625., 90., 700.) - 0.5).abs() < 1e-3);
        assert!((shown(-15., 90., 700.) - 0.5).abs() < 1e-3);
        assert_eq!(shown(640., 90., 700.), 0.);
        assert_eq!(shown(-90., 90., 700.), 0.);
    }
}
