//! The keys, their four layers and how focus moves between them.
//!
//! Layout, layers and navigation are ported from ES-DE's on-screen keyboard
//! (`GuiTextEditKeyboardPopup`, MIT licence, © 2014 Alec Lofquist,
//! © 2020-2024 Leon Styhre, © 2024-2026 Northwestern Software AB).
//!
//! Nothing here draws or types: the view and the home screen turn the
//! `Action`s this returns into pixels and key presses.

use crate::grab::{Dir, Key};

pub const COLUMNS: usize = 13;
pub const ROWS: usize = 5;

/// What a key on the grid is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cap {
    /// Types one of four texts: normal, shift, alt, shift + alt. An empty
    /// one types nothing in that layer.
    Char([&'static str; 4]),
    Delete,
    Ok,
    Shift,
    Alt,
    Space,
    Clear,
    Cancel,
}

/// A key and the grid cells it covers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub cap: Cap,
    pub row: usize,
    pub col: usize,
    pub rows: usize,
    pub cols: usize,
}

const fn char_row(row: usize, layers: [[&'static str; 12]; 4]) -> [Slot; 12] {
    let mut slots = [Slot { cap: Cap::Space, row: 0, col: 0, rows: 1, cols: 1 }; 12];
    let mut col = 0;
    while col < 12 {
        slots[col] = Slot {
            cap: Cap::Char([layers[0][col], layers[1][col], layers[2][col], layers[3][col]]),
            row,
            col,
            rows: 1,
            cols: 1,
        };
        col += 1;
    }
    slots
}

// ES-DE's `kbBaseUS`, one block of four layers per row.
const ROW_0: [Slot; 12] = char_row(0, [
    ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "-", "="],
    ["!", "@", "#", "$", "%", "^", "&", "*", "(", ")", "_", "+"],
    ["¡", "²", "³", "¤", "€", "¼", "½", "¾", "‘", "’", "¥", "×"],
    ["¹", "", "", "£", "", "", "", "", "", "", "", "÷"],
]);
const ROW_1: [Slot; 12] = char_row(1, [
    ["q", "w", "e", "r", "t", "y", "u", "i", "o", "p", "[", "]"],
    ["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P", "{", "}"],
    ["ä", "å", "é", "®", "þ", "ü", "ú", "í", "ó", "ö", "«", "»"],
    ["Ä", "Å", "É", "", "Þ", "Ü", "Ú", "Í", "Ó", "Ö", "", ""],
]);
const ROW_2: [Slot; 12] = char_row(2, [
    ["a", "s", "d", "f", "g", "h", "j", "k", "l", ";", "'", "\\"],
    ["A", "S", "D", "F", "G", "H", "J", "K", "L", ":", "\"", "|"],
    ["á", "ß", "ð", "", "", "", "", "", "ø", "¶", "´", "¬"],
    ["Á", "§", "Ð", "", "", "", "", "", "Ø", "°", "¨", "¦"],
]);
// The last two columns of this row are the wide Alt key.
const ROW_3: [Slot; 12] = char_row(3, [
    ["`", "z", "x", "c", "v", "b", "n", "m", ",", ".", "/", ""],
    ["~", "Z", "X", "C", "V", "B", "N", "M", "<", ">", "?", ""],
    ["", "æ", "", "©", "", "", "ñ", "µ", "ç", "", "¿", ""],
    ["", "Æ", "", "¢", "", "", "Ñ", "Μ", "Ç", "", "", ""],
]);

const fn special(cap: Cap, row: usize, col: usize, rows: usize, cols: usize) -> Slot {
    Slot { cap, row, col, rows, cols }
}

/// Every key, in reading order.
pub const SLOTS: [Slot; 54] = {
    let mut slots = [special(Cap::Space, 0, 0, 1, 1); 54];
    let mut i = 0;
    let mut n = 0;
    while i < 12 {
        slots[n] = ROW_0[i];
        n += 1;
        i += 1;
    }
    slots[n] = special(Cap::Delete, 0, 12, 1, 1);
    n += 1;
    i = 0;
    while i < 12 {
        slots[n] = ROW_1[i];
        n += 1;
        i += 1;
    }
    // OK is two rows tall, beside both the qwerty and the asdf rows.
    slots[n] = special(Cap::Ok, 1, 12, 2, 1);
    n += 1;
    i = 0;
    while i < 12 {
        slots[n] = ROW_2[i];
        n += 1;
        i += 1;
    }
    i = 0;
    while i < 11 {
        slots[n] = ROW_3[i];
        n += 1;
        i += 1;
    }
    slots[n] = special(Cap::Alt, 3, 11, 1, 2);
    n += 1;
    slots[n] = special(Cap::Shift, 4, 0, 1, 2);
    n += 1;
    slots[n] = special(Cap::Space, 4, 2, 1, 7);
    n += 1;
    slots[n] = special(Cap::Clear, 4, 9, 1, 2);
    n += 1;
    slots[n] = special(Cap::Cancel, 4, 11, 1, 2);
    slots
};

/// The key covering a grid cell.
pub fn slot_at(row: usize, col: usize) -> usize {
    SLOTS
        .iter()
        .position(|slot| (slot.row..slot.row + slot.rows).contains(&row) && (slot.col..slot.col + slot.cols).contains(&col))
        .expect("every cell has a key")
}

/// The index of the first key of a kind (Delete, Space...).
pub fn slot_of(cap: Cap) -> usize {
    SLOTS.iter().position(|slot| slot.cap == cap).expect("the key is on the board")
}

/// What the home screen has to do after a press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// Focus moved to another key.
    Moved,
    /// A move that went nowhere: the end of a column, or a blank key.
    Bumped,
    /// Shift or Alt went on or off.
    Layer,
    Type(&'static str),
    Backspace,
    /// Empty the text field.
    Clear,
    /// The next field (Tab), or the previous one (Shift + Tab).
    Field { back: bool },
    /// Move the text cursor.
    Cursor(Dir),
    Enter,
    /// The OK key: done typing.
    Accept,
    /// Put the keyboard away.
    Close,
    Nothing,
}

/// The keyboard's state: where focus is and which layer is showing.
#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    /// The grid cell focus is in. A wide or tall key covers several; the cell
    /// remembers which, so going down onto Space and back up returns to the
    /// same letter (as in ES-DE).
    pub row: usize,
    pub col: usize,
    pub shift: bool,
    pub alt: bool,
    /// Text goes straight into the home screen's own field (the search
    /// page), so any character can be typed. Otherwise it is typed through a
    /// virtual US keyboard, which has keys for ASCII only, and the accents
    /// layer (Alt) is unavailable.
    pub direct: bool,
}

impl Board {
    pub fn new(direct: bool) -> Self {
        // On "q", the first letter.
        Board { row: 1, col: 0, shift: false, alt: false, direct }
    }

    /// The focused key's index in `SLOTS`.
    pub fn focused(&self) -> usize {
        slot_at(self.row, self.col)
    }

    /// Which of a key's four texts is showing.
    pub fn layer(&self) -> usize {
        usize::from(self.shift) + 2 * usize::from(self.alt)
    }

    /// Whether Alt can be turned on.
    pub fn alt_available(&self) -> bool {
        self.direct
    }

    /// The text a character key types in the current layer, if it types
    /// anything here.
    pub fn text(&self, cap: Cap) -> Option<&'static str> {
        let Cap::Char(layers) = cap else { return None };
        let text = layers[self.layer()];
        (!text.is_empty() && (self.direct || text.is_ascii())).then_some(text)
    }

    /// Moves focus one key. Left and right wrap around the ends of a row
    /// when `wrap` is set (a fresh press); a held direction stops at the
    /// end instead, as in ES-DE. Up and down never wrap. Returns whether
    /// focus moved.
    pub fn step(&mut self, dir: Dir, wrap: bool) -> bool {
        let slot = SLOTS[self.focused()];
        let (row, col) = match dir {
            Dir::Left if slot.col > 0 => (self.row, slot.col - 1),
            // Onto the left cell of a wide key at the far end, as ES-DE.
            Dir::Left if wrap => (self.row, SLOTS[slot_at(self.row, COLUMNS - 1)].col),
            Dir::Right if slot.col + slot.cols < COLUMNS => (self.row, slot.col + slot.cols),
            Dir::Right if wrap => (self.row, 0),
            Dir::Up if slot.row > 0 => (slot.row - 1, self.col),
            Dir::Down if slot.row + slot.rows < ROWS => (slot.row + slot.rows, self.col),
            _ => return false,
        };
        (self.row, self.col) = (row, col);
        true
    }

    fn toggle_shift(&mut self) -> Action {
        self.shift = !self.shift;
        Action::Layer
    }

    fn toggle_alt(&mut self) -> Action {
        if !self.alt_available() {
            return Action::Bumped;
        }
        self.alt = !self.alt;
        Action::Layer
    }

    /// A press of a key on the grid.
    fn press(&mut self, cap: Cap) -> Action {
        match cap {
            Cap::Char(_) => self.text(cap).map_or(Action::Bumped, Action::Type),
            Cap::Delete => Action::Backspace,
            Cap::Ok => Action::Accept,
            Cap::Shift => self.toggle_shift(),
            Cap::Alt => self.toggle_alt(),
            Cap::Space => Action::Type(" "),
            Cap::Clear => Action::Clear,
            Cap::Cancel => Action::Close,
        }
    }

    /// A controller press.
    pub fn input(&mut self, key: Key) -> Action {
        match key {
            Key::Move(dir) => {
                if self.step(dir, true) {
                    Action::Moved
                } else {
                    Action::Bumped
                }
            }
            Key::Repeat(dir) => {
                if self.step(dir, false) {
                    Action::Moved
                } else {
                    Action::Nothing
                }
            }
            Key::Press => self.press(SLOTS[self.focused()].cap),
            Key::Click(slot) => {
                let slot = SLOTS[slot.min(SLOTS.len() - 1)];
                (self.row, self.col) = (slot.row, slot.col);
                self.press(slot.cap)
            }
            Key::Back | Key::Close | Key::Home => Action::Close,
            Key::Backspace => Action::Backspace,
            Key::Space => Action::Type(" "),
            Key::Shift => self.toggle_shift(),
            Key::Alt => self.toggle_alt(),
            // The search page has one field, with the cursor always at the
            // end; down leaves it for the results, as the Down arrow does.
            Key::NextField | Key::PreviousField if self.direct => Action::Nothing,
            Key::Cursor(dir) if self.direct && dir != Dir::Down => Action::Nothing,
            Key::NextField => Action::Field { back: false },
            Key::PreviousField => Action::Field { back: true },
            Key::Cursor(dir) => Action::Cursor(dir),
            Key::Enter => Action::Enter,
            // The home screen moves the window itself, and puts it away for
            // the mouse.
            Key::Flip | Key::Mouse => Action::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(row: usize, col: usize) -> Board {
        Board { row, col, ..Board::new(false) }
    }

    #[test]
    fn a_click_presses_the_key_it_is_on() {
        let mut board = Board::new(false);
        assert_eq!(board.input(Key::Click(slot_at(2, 1))), Action::Type("s"));
        assert_eq!((board.row, board.col), (2, 1));
        assert_eq!(board.input(Key::Click(slot_of(Cap::Shift))), Action::Layer);
        assert_eq!(board.input(Key::Click(slot_at(2, 1))), Action::Type("S"));
        assert_eq!(board.input(Key::Click(slot_of(Cap::Cancel))), Action::Close);
    }

    fn cap(board: &Board) -> Cap {
        SLOTS[board.focused()].cap
    }

    fn normal(board: &Board) -> &'static str {
        match cap(board) {
            Cap::Char(layers) => layers[0],
            other => panic!("not a character key: {other:?}"),
        }
    }

    #[test]
    fn every_cell_has_exactly_one_key() {
        for row in 0..ROWS {
            for col in 0..COLUMNS {
                let covering = SLOTS
                    .iter()
                    .filter(|slot| (slot.row..slot.row + slot.rows).contains(&row) && (slot.col..slot.col + slot.cols).contains(&col))
                    .count();
                assert_eq!(covering, 1, "cell {row},{col}");
            }
        }
        let area: usize = SLOTS.iter().map(|slot| slot.rows * slot.cols).sum();
        assert_eq!(area, ROWS * COLUMNS);
    }

    #[test]
    fn rows_match_es_de() {
        let row = |r: usize| -> String {
            (0..COLUMNS)
                .map(|c| match SLOTS[slot_at(r, c)].cap {
                    Cap::Char(layers) => layers[0].to_string(),
                    other => format!("<{other:?}>"),
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(row(0), "1 2 3 4 5 6 7 8 9 0 - = <Delete>");
        assert_eq!(row(1), "q w e r t y u i o p [ ] <Ok>");
        assert_eq!(row(2), "a s d f g h j k l ; ' \\ <Ok>");
        assert_eq!(row(3), "` z x c v b n m , . / <Alt> <Alt>");
        assert_eq!(row(4), "<Shift> <Shift> <Space> <Space> <Space> <Space> <Space> <Space> <Space> <Clear> <Clear> <Cancel> <Cancel>");
    }

    #[test]
    fn special_keys_have_es_de_spans() {
        let span = |cap: Cap| {
            let slot = SLOTS[slot_of(cap)];
            (slot.row, slot.col, slot.rows, slot.cols)
        };
        assert_eq!(span(Cap::Delete), (0, 12, 1, 1));
        assert_eq!(span(Cap::Ok), (1, 12, 2, 1));
        assert_eq!(span(Cap::Alt), (3, 11, 1, 2));
        assert_eq!(span(Cap::Shift), (4, 0, 1, 2));
        assert_eq!(span(Cap::Space), (4, 2, 1, 7));
        assert_eq!(span(Cap::Clear), (4, 9, 1, 2));
        assert_eq!(span(Cap::Cancel), (4, 11, 1, 2));
    }

    #[test]
    fn starts_on_q() {
        assert_eq!(normal(&Board::new(false)), "q");
    }

    #[test]
    fn left_and_right_wrap_on_a_press() {
        let mut board = at(1, 0);
        assert_eq!(board.input(Key::Move(Dir::Left)), Action::Moved);
        assert_eq!(cap(&board), Cap::Ok);
        assert_eq!(board.input(Key::Move(Dir::Right)), Action::Moved);
        assert_eq!(normal(&board), "q");
        // Every row wraps both ways.
        for row in 0..ROWS {
            let mut board = at(row, 0);
            let first = board.focused();
            board.step(Dir::Left, true);
            assert_eq!(board.focused(), slot_at(row, COLUMNS - 1), "row {row}");
            board.step(Dir::Right, true);
            assert_eq!(board.focused(), first, "row {row}");
        }
    }

    #[test]
    fn wrapping_left_lands_on_the_left_cell_of_a_wide_key() {
        // From ` left onto Alt, then up: the backslash under Alt's left half,
        // not OK.
        let mut board = at(3, 0);
        board.step(Dir::Left, true);
        assert_eq!(cap(&board), Cap::Alt);
        board.step(Dir::Up, true);
        assert_eq!(normal(&board), "\\");
        // From Shift left onto Cancel, then up onto Alt.
        let mut board = at(4, 0);
        board.step(Dir::Left, true);
        assert_eq!(cap(&board), Cap::Cancel);
        board.step(Dir::Up, true);
        assert_eq!(cap(&board), Cap::Alt);
        board.step(Dir::Up, true);
        assert_eq!(normal(&board), "\\");
    }

    #[test]
    fn a_held_direction_stops_at_the_end_of_a_row() {
        let mut board = at(0, 10);
        assert_eq!(board.input(Key::Repeat(Dir::Right)), Action::Moved);
        assert_eq!(normal(&board), "=");
        assert_eq!(board.input(Key::Repeat(Dir::Right)), Action::Moved);
        assert_eq!(cap(&board), Cap::Delete);
        assert_eq!(board.input(Key::Repeat(Dir::Right)), Action::Nothing);
        assert_eq!(cap(&board), Cap::Delete);
        let mut board = at(2, 0);
        assert_eq!(board.input(Key::Repeat(Dir::Left)), Action::Nothing);
        assert_eq!(normal(&board), "a");
    }

    #[test]
    fn up_and_down_stop_at_the_top_and_bottom() {
        let mut board = at(0, 3);
        assert_eq!(board.input(Key::Move(Dir::Up)), Action::Bumped);
        assert_eq!(normal(&board), "4");
        let mut board = at(4, 4);
        assert_eq!(board.input(Key::Move(Dir::Down)), Action::Bumped);
        assert_eq!(cap(&board), Cap::Space);
    }

    #[test]
    fn walking_down_a_column() {
        let mut board = at(0, 4);
        let mut seen = vec![normal(&board)];
        for _ in 0..3 {
            assert!(board.step(Dir::Down, true));
            seen.push(normal(&board));
        }
        assert_eq!(seen, ["5", "t", "g", "v"]);
        assert!(board.step(Dir::Down, true));
        assert_eq!(cap(&board), Cap::Space);
    }

    #[test]
    fn the_tall_ok_key_is_one_stop() {
        // From ] (row 1) right onto OK, then down leaves OK for Alt: one
        // press, not two.
        let mut board = at(1, 11);
        board.step(Dir::Right, true);
        assert_eq!(cap(&board), Cap::Ok);
        board.step(Dir::Down, true);
        assert_eq!(cap(&board), Cap::Alt);
        // And up from OK reached on the asdf row goes to Delete.
        let mut board = at(2, 11);
        board.step(Dir::Right, true);
        assert_eq!(cap(&board), Cap::Ok);
        board.step(Dir::Up, true);
        assert_eq!(cap(&board), Cap::Delete);
    }

    #[test]
    fn leaving_ok_sideways_keeps_the_row_it_was_entered_on() {
        let mut board = at(2, 11);
        board.step(Dir::Right, true);
        board.step(Dir::Left, true);
        assert_eq!(normal(&board), "\\");
        let mut board = at(1, 11);
        board.step(Dir::Right, true);
        board.step(Dir::Left, true);
        assert_eq!(normal(&board), "]");
        // Wrapping right off OK lands at the start of that same row.
        let mut board = at(2, 12);
        board.step(Dir::Right, true);
        assert_eq!(normal(&board), "a");
    }

    #[test]
    fn wide_keys_remember_the_column() {
        // Down from "b" onto Space and back up returns to "b", not to the
        // middle of the row.
        let mut board = at(3, 5);
        board.step(Dir::Down, true);
        assert_eq!(cap(&board), Cap::Space);
        board.step(Dir::Up, true);
        assert_eq!(normal(&board), "b");
        // Sideways off a wide key leaves from its edge: Space, then right,
        // is Clear, then left is Space again, then left is Shift.
        let mut board = at(4, 3);
        board.step(Dir::Right, true);
        assert_eq!(cap(&board), Cap::Clear);
        board.step(Dir::Left, true);
        assert_eq!(cap(&board), Cap::Space);
        board.step(Dir::Left, true);
        assert_eq!(cap(&board), Cap::Shift);
        board.step(Dir::Left, true);
        assert_eq!(cap(&board), Cap::Cancel);
        // Up from the wide Alt key goes to the column it was entered on.
        let mut board = at(3, 10);
        board.step(Dir::Right, true);
        assert_eq!(cap(&board), Cap::Alt);
        board.step(Dir::Up, true);
        assert_eq!(normal(&board), "\\");
    }

    #[test]
    fn every_key_can_be_reached_and_left() {
        // From any key, some press moves focus, and a walk of the grid by
        // rows visits every key.
        let mut reached = vec![false; SLOTS.len()];
        for row in 0..ROWS {
            let mut board = at(row, 0);
            for _ in 0..COLUMNS {
                reached[board.focused()] = true;
                board.step(Dir::Right, false);
            }
        }
        assert!(reached.iter().all(|&r| r), "{reached:?}");
        for (i, slot) in SLOTS.iter().enumerate() {
            let board = at(slot.row, slot.col);
            assert_eq!(board.focused(), i);
            for dir in [Dir::Left, Dir::Right] {
                let mut moved = board.clone();
                assert!(moved.step(dir, true) && moved.focused() != i, "{slot:?} {dir:?}");
            }
        }
    }

    #[test]
    fn layers() {
        let mut board = at(1, 2);
        assert_eq!(board.input(Key::Press), Action::Type("e"));
        assert_eq!(board.input(Key::Shift), Action::Layer);
        assert_eq!(board.input(Key::Press), Action::Type("E"));
        // Shift stays on until it is pressed again, as in ES-DE.
        assert_eq!(board.input(Key::Press), Action::Type("E"));
        board.input(Key::Shift);
        assert_eq!(board.input(Key::Press), Action::Type("e"));

        let mut board = Board { row: 1, col: 2, ..Board::new(true) };
        assert_eq!(board.input(Key::Alt), Action::Layer);
        assert_eq!(board.input(Key::Press), Action::Type("é"));
        board.input(Key::Shift);
        assert_eq!(board.input(Key::Press), Action::Type("É"));
        board.input(Key::Alt);
        assert_eq!(board.input(Key::Press), Action::Type("E"));
    }

    #[test]
    fn every_key_in_every_layer() {
        // The text each character key types, row by row, in each layer, on
        // the search page (direct, every layer available).
        let expected = [
            ["1234567890-=", "qwertyuiop[]", "asdfghjkl;'\\", "`zxcvbnm,./"],
            ["!@#$%^&*()_+", "QWERTYUIOP{}", "ASDFGHJKL:\"|", "~ZXCVBNM<>?"],
            ["¡²³¤€¼½¾‘’¥×", "äåé®þüúíóö«»", "áßð·····ø¶´¬", "·æ·©··ñµç·¿"],
            ["¹··£·······÷", "ÄÅÉ·ÞÜÚÍÓÖ··", "Á§Ð·····Ø°¨¦", "·Æ·¢··ÑΜÇ··"],
        ];
        for (layer, rows) in expected.iter().enumerate() {
            let mut board = Board::new(true);
            board.shift = layer & 1 == 1;
            board.alt = layer & 2 == 2;
            for (row, want) in rows.iter().enumerate() {
                let got: String = (0..if row == 3 { 11 } else { 12 })
                    .map(|col| {
                        let mut board = Board { row, col, ..board.clone() };
                        match board.input(Key::Press) {
                            Action::Type(text) => text,
                            Action::Bumped => "·",
                            other => panic!("{other:?}"),
                        }
                    })
                    .collect();
                assert_eq!(&got, want, "layer {layer} row {row}");
            }
        }
    }

    #[test]
    fn special_keys() {
        let press = |cap: Cap, board: &mut Board| {
            let slot = SLOTS[slot_of(cap)];
            (board.row, board.col) = (slot.row, slot.col);
            board.input(Key::Press)
        };
        let mut board = Board::new(false);
        assert_eq!(press(Cap::Delete, &mut board), Action::Backspace);
        assert_eq!(press(Cap::Ok, &mut board), Action::Accept);
        assert_eq!(press(Cap::Space, &mut board), Action::Type(" "));
        assert_eq!(press(Cap::Clear, &mut board), Action::Clear);
        assert_eq!(press(Cap::Cancel, &mut board), Action::Close);
        assert_eq!(press(Cap::Shift, &mut board), Action::Layer);
        assert!(board.shift);
        // Space types a space in every layer.
        assert_eq!(press(Cap::Space, &mut board), Action::Type(" "));
    }

    #[test]
    fn alt_only_where_any_character_can_be_typed() {
        let mut board = Board::new(false);
        assert_eq!(board.input(Key::Alt), Action::Bumped);
        assert!(!board.alt);
        let slot = SLOTS[slot_of(Cap::Alt)];
        (board.row, board.col) = (slot.row, slot.col);
        assert_eq!(board.input(Key::Press), Action::Bumped);
        assert!(!board.alt);
        // Through the virtual US keyboard, every key that types anything
        // types ASCII.
        for shift in [false, true] {
            board.shift = shift;
            for slot in SLOTS {
                if let Some(text) = board.text(slot.cap) {
                    assert!(text.is_ascii(), "{text}");
                }
            }
        }
    }

    #[test]
    fn controller_buttons() {
        let mut board = Board::new(false);
        assert_eq!(board.input(Key::Back), Action::Close);
        assert_eq!(board.input(Key::Close), Action::Close);
        assert_eq!(board.input(Key::Backspace), Action::Backspace);
        assert_eq!(board.input(Key::Space), Action::Type(" "));
        assert_eq!(board.input(Key::NextField), Action::Field { back: false });
        assert_eq!(board.input(Key::PreviousField), Action::Field { back: true });
        assert_eq!(board.input(Key::Cursor(Dir::Left)), Action::Cursor(Dir::Left));
        assert_eq!(board.input(Key::Enter), Action::Enter);
        assert_eq!(board.input(Key::Flip), Action::Nothing);
        // None of those moved focus.
        assert_eq!(board, Board::new(false));
        // On the search page there are no other fields and no cursor to move.
        let mut board = Board::new(true);
        for key in [Key::NextField, Key::PreviousField, Key::Cursor(Dir::Left), Key::Cursor(Dir::Right), Key::Cursor(Dir::Up)] {
            assert_eq!(board.input(key), Action::Nothing, "{key:?}");
        }
        assert_eq!(board.input(Key::Cursor(Dir::Down)), Action::Cursor(Dir::Down));
        assert_eq!(board.input(Key::Enter), Action::Enter);
    }
}
