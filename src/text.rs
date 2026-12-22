//! Drawing words on the TV.

use gpui::{Pixels, Styled};

/// How far below its line a letter of Patrick Hand can reach when lines are
/// set as close as they are here, as a part of the letters' size: the font
/// wants lines 1.35 times that size apart, and big titles get 1.05.
const TAIL: f32 = 0.16;

/// For text cut off at its own box (`truncate`, `line_clamp`): the box goes
/// on far enough below for the tails of g, p and y, which it cut through,
/// and what comes after stays where it was.
pub trait Tails: Styled {
    /// `size` is the size of the letters.
    fn tails(self, size: Pixels) -> Self {
        self.pb(size * TAIL).mb(-size * TAIL)
    }
}

impl<T: Styled> Tails for T {}
