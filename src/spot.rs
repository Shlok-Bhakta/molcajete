//! What a mouse can click on the home screen and its pages. Whatever the
//! focus can go to, or a button does, is drawn with a see-through cover that
//! says which it is (`over`). A click on one reaches the window's root after
//! it (home/mouse.rs), which puts the focus there and presses A on it: a
//! mouse does nothing the controller does not.

use std::cell::Cell;

use gpui::{Div, Hsla, MouseButton, Pixels, Point, Stateful, div, prelude::*, px};

use crate::input::Nav;

/// Something to click, on whatever is in front. The numbers are places in
/// its list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    /// What this button does, wherever the focus is.
    Press(Nav),
    /// A shelf's name, a section of Settings, a tab.
    Section(usize),
    /// A row of a page, a panel or a menu.
    Row(usize),
    /// A row's slider, that far along: 0 to `LEVELS`.
    Level(usize, usize),
    /// An answer to a question, or a line of a list to pick from.
    Choice(usize),
    /// A text field.
    Field,
    /// A filter over a list.
    Filter(usize),
    /// A tile of the shelf in front, or a search result.
    Tile(usize),
    /// On a show's or movie's page.
    Button(usize),
    Season(usize),
    Episode(usize),
    Like(usize),
    /// A panel, where there is nothing on it: not what is behind.
    Nothing,
}

/// How many steps a slider has: 5% each.
pub const LEVELS: usize = 20;

thread_local! {
    /// What the mouse is over, by the event at that place: what is on top is
    /// told first, and the rest are too late.
    static UNDER: Cell<Option<(Point<Pixels>, Spot)>> = const { Cell::new(None) };
    /// The mouse is what is used now, not the buttons: what it is over
    /// lights up.
    static USED: Cell<bool> = const { Cell::new(false) };
}

fn tell(at: Point<Pixels>, spot: Spot) {
    if UNDER.get().is_none_or(|(place, _)| place != at) {
        UNDER.set(Some((at, spot)));
    }
}

/// What the event at `at` was over, for the root, which hears of it last.
pub fn under(at: Point<Pixels>) -> Option<Spot> {
    UNDER.take().filter(|(place, _)| *place == at).map(|(_, spot)| spot)
}

/// Whether the mouse is used now: whether that is news.
pub fn used(used: bool) -> bool {
    USED.replace(used) != used
}

pub fn in_use() -> bool {
    USED.get()
}

/// Says to the root what this is, whatever is done to it.
fn telling(on: Div, spot: Spot) -> Div {
    on.on_mouse_move(move |event, _, _| tell(event.position, spot))
        .on_mouse_down(MouseButton::Left, move |event, _, _| tell(event.position, spot))
        .on_mouse_down(MouseButton::Right, move |event, _, _| tell(event.position, spot))
        .on_scroll(move |event, _, _| tell(event.position, spot))
}

/// The cover for a `spot`, over all of what it is a child of: it lights up a
/// little under the mouse, its corners `round`.
pub fn over(spot: Spot, round: Pixels) -> Stateful<Div> {
    lit(spot, round, 0.)
}

/// As `over`, reaching `past` its sides: for a row of words with no edge.
pub fn past(spot: Spot, round: Pixels, past: Pixels) -> Stateful<Div> {
    lit(spot, round, f32::from(past))
}

fn lit(spot: Spot, round: Pixels, past: f32) -> Stateful<Div> {
    const GLOW: Hsla = Hsla { h: 0., s: 0., l: 1., a: 0.08 };
    let cover = div().absolute().top_0().bottom_0().left(px(-past)).right(px(-past)).rounded(round);
    let cover = telling(cover, spot).id(format!("{spot:?}"));
    if in_use() { cover.hover(|cover| cover.bg(GLOW)) } else { cover }
}

/// What the mouse finds of a panel where nothing on it is: goes behind all
/// that is on it.
pub fn panel(on: Div) -> Div {
    telling(on, Spot::Nothing).occlude()
}

/// A row of words made one to click, a little past its sides.
pub fn row(on: Div, index: usize, k: f32) -> Div {
    on.relative().child(past(Spot::Row(index), px(18. * k), px(20. * k)))
}

/// A value to change with left and right, between its arrows, which do the
/// same.
pub fn arrows(words: impl IntoElement, size: Pixels, color: impl Into<Hsla>) -> Div {
    let arrow = |mark: &'static str, nav| div().flex_none().px(size * 0.24).child(mark).child(over(Spot::Press(nav), size * 0.3));
    let words = div().min_w_0().truncate().child(words);
    div().min_w_0().flex().items_center().text_size(size).text_color(color.into()).child(arrow("‹", Nav::Left)).child(words).child(arrow("›", Nav::Right))
}

/// The cover for the slider of `row`: clicked or dragged anywhere along it.
/// Over a bar of any width, and a little above and below.
pub fn slider(row: usize, k: f32) -> Div {
    let reach = px(20. * k);
    div().absolute().left(-reach / 2.).right(-reach / 2.).top(-reach).bottom(-reach).flex().children((0..=LEVELS).map(|level| telling(div().flex_1().h_full(), Spot::Level(row, level))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    #[test]
    fn what_is_on_top_is_what_is_clicked() {
        let at = point(px(10.), px(20.));
        tell(at, Spot::Tile(3));
        tell(at, Spot::Nothing);
        assert_eq!(under(at), Some(Spot::Tile(3)));
        // Taken, and one that nobody asked for is not the next one's.
        assert_eq!(under(at), None);
        tell(at, Spot::Press(Nav::Back));
        let next = point(px(11.), px(20.));
        assert_eq!(under(next), None);
        tell(at, Spot::Press(Nav::Back));
        tell(next, Spot::Row(1));
        assert_eq!(under(next), Some(Spot::Row(1)));
    }

    #[test]
    fn it_is_news_once() {
        assert!(used(true) && in_use());
        assert!(!used(true));
        assert!(used(false) && !in_use());
    }
}
