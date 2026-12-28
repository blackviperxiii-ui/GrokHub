//! One triangle's `paint_color` code: which filament prints each piece of it.
//!
//! A brush stroke rarely follows the mesh, so a slicer cuts a triangle into
//! smaller ones where colours meet and stores the cuts as a tree. The code is
//! that tree in hex digits, read from the last character to the first:
//!
//! - low two bits `0`: a leaf, one colour. The high two bits are its state
//!   0 to 2, or 3 for "the state is 3 plus the next digit".
//! - low two bits `1` to `3`: a cut of that many sides, followed by one more
//!   child than sides. The high two bits name the side the cut starts from.
//!
//! State 0 is unpainted. Any other state is a filament, counted from 1.

use std::fmt;

/// Cuts inside cuts. Each one at least halves a side; files painted by hand
/// reach about 11. The limit keeps a hostile file from overflowing the stack
/// of code that walks the tree.
pub const MAX_DEPTH: usize = 32;

/// What a leaf is painted with: nothing, or a filament.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct State(u16);

impl State {
    pub const UNPAINTED: State = State(0);
    /// The highest filament [`HighForm::Fixed`] can write.
    const MAX: u16 = 17 + 0xFF;

    /// The filament in this slot, counted from 1 as the slicers do.
    pub fn filament(slot: u16) -> Option<State> {
        (1..=Self::MAX).contains(&slot).then_some(State(slot))
    }

    /// The filament's slot, counted from 1. `None` when unpainted.
    pub fn slot(self) -> Option<u16> {
        (self.0 > 0).then_some(self.0)
    }
}

/// How filament 17 and up is written. Slicers disagree, and nothing in one
/// code says which is meant; below 17 both read the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighForm {
    /// `E`, then two digits, low one first, added to 17. PrusaSlicer's newer
    /// form.
    Fixed,
    /// Each `F` adds 15 and reads on, so `E` alone is 17. Bambu Studio and
    /// OrcaSlicer.
    Chained,
}

/// One step of the tree, in the order the code stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Node {
    Leaf(State),
    /// A cut of `sides` sides (1 to 3). Its `sides + 1` children come next,
    /// the slicer's last child first. `special` (0 to 2) is the side a one or
    /// two sided cut starts from.
    Split {
        sides: u8,
        special: u8,
    },
}

/// A whole code, always exactly one complete tree.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Paint {
    nodes: Vec<Node>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaintError {
    /// The code ends before the tree does.
    CutShort,
    /// The tree ends before the code does.
    LeftOver,
    /// A character that is not a hex digit.
    NotHex,
    /// A cut from a side a triangle does not have.
    BadSide,
    /// A digit [`HighForm::Fixed`] gives no meaning, or a filament past 272.
    BadFilament,
    /// More than [`MAX_DEPTH`] cuts inside each other.
    TooDeep,
}

impl fmt::Display for PaintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PaintError::CutShort => "the paint code is cut short",
            PaintError::LeftOver => "the paint code has digits left over",
            PaintError::NotHex => "the paint code has a character that is not a hex digit",
            PaintError::BadSide => "the paint code cuts a side a triangle does not have",
            PaintError::BadFilament => "the paint code names a filament that can't exist",
            PaintError::TooDeep => "the paint code cuts a triangle too many times",
        })
    }
}

impl std::error::Error for PaintError {}

impl Paint {
    /// A triangle in one state, with no cuts.
    pub fn solid(state: State) -> Paint {
        Paint {
            nodes: vec![Node::Leaf(state)],
        }
    }

    pub fn decode(code: &str, form: HighForm) -> Result<Paint, PaintError> {
        let mut digits = code.bytes().rev().map(|b| {
            (b as char)
                .to_digit(16)
                .map(|d| d as u8)
                .ok_or(PaintError::NotHex)
        });
        let mut next = || digits.next().unwrap_or(Err(PaintError::CutShort));
        let mut nodes = Vec::with_capacity(code.len());
        // Children still to read at each cut the current one is inside.
        let mut open: Vec<u8> = Vec::new();
        loop {
            let digit = next()?;
            let (sides, high) = (digit & 3, digit >> 2);
            if sides > 0 {
                if high == 3 {
                    return Err(PaintError::BadSide);
                }
                if open.len() == MAX_DEPTH {
                    return Err(PaintError::TooDeep);
                }
                nodes.push(Node::Split {
                    sides,
                    special: high,
                });
                open.push(sides + 1);
                continue;
            }
            let state = match high {
                3 => high_state(&mut next, form)?,
                low => u16::from(low),
            };
            nodes.push(Node::Leaf(State(state)));
            while let Some(left) = open.last_mut() {
                *left -= 1;
                if *left > 0 {
                    break;
                }
                open.pop();
            }
            if open.is_empty() {
                break;
            }
        }
        match digits.next() {
            None => Ok(Paint { nodes }),
            Some(Ok(_)) => Err(PaintError::LeftOver),
            Some(Err(e)) => Err(e),
        }
    }

    /// The code a slicer would write: upper case, and digit for digit the one
    /// that was decoded with the same `form`.
    pub fn encode(&self, form: HighForm) -> String {
        let mut digits: Vec<u8> = Vec::with_capacity(self.nodes.len());
        for node in &self.nodes {
            match *node {
                Node::Split { sides, special } => digits.push(special << 2 | sides),
                Node::Leaf(State(state @ 0..=2)) => digits.push((state as u8) << 2),
                Node::Leaf(State(state)) => {
                    digits.push(0b1100);
                    push_high(&mut digits, state - 3, form);
                }
            }
        }
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        digits
            .iter()
            .rev()
            .map(|d| char::from(HEX[usize::from(*d)]))
            .collect()
    }

    /// The tree, a cut before its children.
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// Every piece's state, in the order the code stores them.
    pub fn states(&self) -> impl Iterator<Item = State> + '_ {
        self.nodes.iter().filter_map(|node| match node {
            Node::Leaf(state) => Some(*state),
            Node::Split { .. } => None,
        })
    }

    /// Sorted, deduplicated 1-based filament slots referenced by painted leaves.
    pub fn filament_slots(&self) -> Vec<u16> {
        let mut slots: Vec<u16> = self.states().filter_map(State::slot).collect();
        slots.sort_unstable();
        slots.dedup();
        slots
    }

    /// Repaint every piece, keeping the cuts: `f` gets each piece's state.
    pub fn map(&mut self, mut f: impl FnMut(State) -> State) {
        for node in &mut self.nodes {
            if let Node::Leaf(state) = node {
                *state = f(*state);
            }
        }
    }
}

/// A state of 3 or more, from the digits after its leaf.
fn high_state(
    next: &mut impl FnMut() -> Result<u8, PaintError>,
    form: HighForm,
) -> Result<u16, PaintError> {
    let digit = next()?;
    let past_three = match (form, digit) {
        (_, 0..=13) => u16::from(digit),
        (HighForm::Fixed, 14) => 14 + (u16::from(next()?) | u16::from(next()?) << 4),
        (HighForm::Fixed, _) => return Err(PaintError::BadFilament),
        (HighForm::Chained, _) => {
            let (mut sum, mut digit) = (0, digit);
            while digit == 15 {
                sum += 15;
                if sum > State::MAX {
                    return Err(PaintError::BadFilament);
                }
                digit = next()?;
            }
            sum + u16::from(digit)
        }
    };
    match past_three + 3 {
        state if state <= State::MAX => Ok(state),
        _ => Err(PaintError::BadFilament),
    }
}

/// The digits after a leaf, for `past_three` = state - 3.
fn push_high(digits: &mut Vec<u8>, past_three: u16, form: HighForm) {
    match form {
        HighForm::Fixed if past_three >= 14 => {
            let value = past_three - 14;
            digits.extend([14, (value & 15) as u8, (value >> 4) as u8]);
        }
        _ => {
            digits.extend((0..past_three / 15).map(|_| 15));
            digits.push((past_three % 15) as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HighForm::{Chained, Fixed};
    use super::*;

    fn slot(n: u16) -> Node {
        Node::Leaf(State::filament(n).unwrap())
    }

    const BARE: Node = Node::Leaf(State::UNPAINTED);

    fn split(sides: u8, special: u8) -> Node {
        Node::Split { sides, special }
    }

    #[test]
    fn whole_triangles_read_and_write_as_the_slicers_do() {
        for (code, node) in [
            ("0", BARE),
            ("4", slot(1)),
            ("8", slot(2)),
            ("0C", slot(3)),
            ("1C", slot(4)),
            ("2C", slot(5)),
            ("DC", slot(16)),
        ] {
            for form in [Fixed, Chained] {
                let paint = Paint::decode(code, form).unwrap();
                assert_eq!(paint.nodes(), [node], "{code} {form:?}");
                assert_eq!(paint.encode(form), code, "{form:?}");
            }
        }
        assert_eq!(
            Paint::solid(State::filament(4).unwrap()).encode(Fixed),
            "1C"
        );
        assert_eq!(Paint::decode("1c", Fixed).unwrap().encode(Fixed), "1C");
    }

    #[test]
    fn filament_17_and_up_has_two_forms() {
        let top = format!("E{}C", "F".repeat(17));
        for (n, fixed, chained) in [
            (17, "00EC", "EC"),
            (18, "01EC", "0FC"),
            (32, "0FEC", "EFC"),
            (33, "10EC", "0FFC"),
            (272, "FFEC", top.as_str()),
        ] {
            for (form, code) in [(Fixed, fixed), (Chained, chained)] {
                let paint = Paint::decode(code, form).unwrap();
                assert_eq!(paint.nodes(), [slot(n)], "{code} {form:?}");
                assert_eq!(paint.encode(form), code, "{form:?}");
            }
        }
    }

    #[test]
    fn a_cut_triangle_keeps_its_tree() {
        // Read backwards: 3 cuts every side, then four children.
        let one = Paint::decode("44043", Fixed).unwrap();
        assert_eq!(one.nodes(), [split(3, 0), slot(1), BARE, slot(1), slot(1)]);

        // A one sided cut whose second child is cut again, from side 2.
        let two = Paint::decode("0C80A1C1", Fixed).unwrap();
        assert_eq!(
            two.nodes(),
            [split(1, 0), slot(4), split(2, 2), BARE, slot(2), slot(3)]
        );
        for (paint, code) in [(one, "44043"), (two, "0C80A1C1")] {
            assert_eq!(paint.encode(Fixed), code);
            assert_eq!(paint.encode(Chained), code);
        }
    }

    #[test]
    fn repainting_keeps_the_cuts() {
        let mut paint = Paint::decode("0C80A1C1", Fixed).unwrap();
        paint.map(|s| match s.slot() {
            Some(4) => State::filament(20).unwrap(),
            _ => s,
        });
        assert_eq!(paint.encode(Fixed), "0C80A03EC1");
        assert_eq!(paint.encode(Chained), "0C80A2FC1");
    }

    #[test]
    fn a_broken_code_is_an_error() {
        let deep = |cuts: usize| format!("{}{}", "0".repeat(cuts + 1), "1".repeat(cuts));
        for (code, form, want) in [
            ("", Fixed, PaintError::CutShort),
            ("C", Fixed, PaintError::CutShort),
            ("0EC", Fixed, PaintError::CutShort),
            ("FC", Chained, PaintError::CutShort),
            ("4043", Fixed, PaintError::CutShort),
            ("44", Fixed, PaintError::LeftOver),
            ("444043", Fixed, PaintError::LeftOver),
            ("0x4", Fixed, PaintError::NotHex),
            ("G", Fixed, PaintError::NotHex),
            ("4\u{e9}", Fixed, PaintError::NotHex),
            ("44D", Fixed, PaintError::BadSide),
            ("FC", Fixed, PaintError::BadFilament),
            (
                &format!("0{}C", "F".repeat(18)),
                Chained,
                PaintError::BadFilament,
            ),
            (&deep(MAX_DEPTH + 1), Fixed, PaintError::TooDeep),
            (&"1".repeat(1_000_000), Fixed, PaintError::TooDeep),
            (
                &format!("{}C", "F".repeat(1_000_000)),
                Chained,
                PaintError::BadFilament,
            ),
        ] {
            let shown = &code[..code.len().min(24)];
            assert_eq!(Paint::decode(code, form), Err(want), "{shown} {form:?}");
        }
        assert!(Paint::decode(&deep(MAX_DEPTH), Fixed).is_ok());
    }

    #[test]
    fn a_slot_is_1_to_272() {
        assert_eq!(State::filament(0), None);
        assert_eq!(State::filament(273), None);
        assert_eq!(State::filament(272).unwrap().slot(), Some(272));
        assert_eq!(State::UNPAINTED.slot(), None);
    }

    #[test]
    fn filament_slots_lists_unique_sorted_painted_slots() {
        // Cut tree containing slots 4, unpainted, 2, 3 (from test above).
        let mixed = Paint::decode("0C80A1C1", Fixed).unwrap();
        assert_eq!(mixed.filament_slots(), vec![2, 3, 4]);
        // Whole triangle unpainted.
        assert_eq!(
            Paint::solid(State::UNPAINTED).filament_slots(),
            Vec::<u16>::new()
        );
        // Duplicate slot leaves deduplicated.
        let dup = Paint::decode("44043", Fixed).unwrap();
        assert_eq!(dup.filament_slots(), vec![1]);
    }
}
