//! Letter widths of fonts the built-in one stands in for.
//!
//! Text in a drawing is placed by the width its letters have in the font of its
//! style. With that font missing, the built-in letters take these widths, so
//! that texts next to each other keep their distance.

/// The advances of a font, in text heights.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LetterWidths {
    /// For the characters from blank to `~`, in units of `unit` to the height.
    /// 0 stands for a width that is not known.
    table: Option<(&'static [u16; 95], f64)>,
    /// What the widths of the table, or those of the built-in font without
    /// one, are multiplied by.
    factor: f64,
}

impl LetterWidths {
    /// The widths of a font file or typeface, when they are known.
    pub(crate) fn of_font(name: &str) -> Option<Self> {
        let name = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
        let name = name.strip_suffix(".shx").or(name.strip_suffix(".ttf")).unwrap_or(&name);
        let (table, factor) = match name {
            "txt" => (Some((&TXT, 1000.0)), 1.0),
            "monotxt" => (Some((&[1; 95], 1.0)), 1.0),
            "romans" | "romand" | "simplex" | "romans_iv25" => (Some((&SIMPLEX, 21.0)), 1.0),
            "romant" => (Some((&SIMPLEX, 21.0)), 1.05),
            "arial" | "arialuni" | "helvetica" => (Some((&SANS, 716.0)), 1.0),
            "arialn" | "arial narrow" => (Some((&SANS, 716.0)), 0.82),
            "tahoma" => (Some((&SANS, 716.0)), 0.97),
            "isocp" | "isocp2" | "isocp3" => (None, 0.96),
            _ => return None,
        };
        Some(LetterWidths { table, factor })
    }

    /// Whether the width of each letter is known, not only of them together.
    pub(crate) fn are_exact(&self) -> bool {
        self.table.is_some()
    }

    /// The advance of `ch`, which the built-in font gives `own`.
    pub(crate) fn advance(&self, ch: char, own: f64) -> f64 {
        let known = self.table.and_then(|(table, unit)| {
            let index = (ch as usize).checked_sub(' ' as usize)?;
            let width = *table.get(index).filter(|&&width| width > 0)?;
            Some(f64::from(width) / unit)
        });
        known.unwrap_or(own) * self.factor
    }
}

/// Thousandths of the text height, from the widths drawings keep of their
/// paragraph texts and of centred and right-aligned texts.
#[rustfmt::skip]
const TXT: [u16; 95] = [
    // blank ! " # $ % & ' ( ) * + , - . /
    1000, 0, 667, 1000, 1000, 1000, 1000, 500, 667, 667, 1000, 1000, 500, 1000, 333, 1000,
    // 0 to 9 : ; < = > ?
    833, 667, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 333, 0, 1000, 1000, 1000, 1000,
    // @ A to O
    1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 667, 1000, 1000, 1000, 1000, 1000, 1000,
    // P to Z [ \ ] ^ _
    1000, 1000, 1000, 1000, 1000, 1000, 1333, 1333, 1000, 1000, 1000, 667, 1000, 667, 0, 1000,
    // ` a to o
    0, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 333, 0, 1000, 500, 1000, 1000, 1000,
    // p to z { | } ~
    1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 0, 0, 0, 1000,
];

/// The simplex Roman of the Hershey fonts, 21 units high, with the wider blank
/// of CAD fonts.
#[rustfmt::skip]
const SIMPLEX: [u16; 95] = [
    21, 10, 16, 21, 20, 24, 26, 10, 14, 14, 16, 26, 10, 26, 10, 22,
    20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 10, 10, 24, 26, 24, 18,
    27, 18, 21, 21, 21, 19, 18, 21, 22, 8, 16, 21, 17, 24, 22, 22,
    21, 22, 21, 20, 16, 22, 18, 24, 20, 18, 20, 14, 14, 14, 16, 16,
    10, 19, 19, 18, 19, 18, 12, 19, 19, 8, 10, 17, 8, 30, 19, 19,
    19, 19, 13, 17, 12, 19, 16, 22, 17, 16, 17, 14, 8, 14, 24,
];

/// The usual sans serif, its capitals 716 units high.
#[rustfmt::skip]
const SANS: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556,
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556,
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556,
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_are_found_by_file_name() {
        let txt = LetterWidths::of_font("C:\\Fonts\\TXT.SHX").unwrap();
        assert_eq!(txt.advance('A', 0.5), 1.0);
        assert_eq!(txt.advance('0', 0.5), 0.833);
        assert_eq!(txt.advance('W', 0.5), 1.333);
        // Not in the table: the width of the built-in letter.
        assert_eq!(txt.advance('\u{00B0}', 0.5), 0.5);
        assert_eq!(LetterWidths::of_font("isocp").unwrap().advance('A', 1.0), 0.96);
        assert!(LetterWidths::of_font("romans.shx").unwrap().are_exact());
        assert!(LetterWidths::of_font("company.shx").is_none());
    }
}
