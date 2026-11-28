use std::cmp::Ordering;

/// Sorted, non-overlapping inclusive ranges of zero-width Unicode codepoints
/// (combining marks, variation selectors, joiners, format controls, Hangul V/T jamo).
const ZERO_WIDTH_RANGES: &[(u32, u32)] = &[
    (0x0000, 0x001F), // C0 controls
    (0x007F, 0x009F), // DEL + C1 controls
    (0x0300, 0x036F), // Combining Diacritical Marks
    (0x0483, 0x0489), // Combining Cyrillic Marks
    (0x0591, 0x05BD), // Hebrew accents & points
    (0x05BF, 0x05BF),
    (0x05C1, 0x05C2),
    (0x05C4, 0x05C5),
    (0x05C7, 0x05C7),
    (0x0610, 0x061A), // Arabic marks
    (0x061C, 0x061C), // Arabic Letter Mark
    (0x064B, 0x065F),
    (0x0670, 0x0670),
    (0x06D6, 0x06DC),
    (0x06DF, 0x06E4),
    (0x06E7, 0x06E8),
    (0x06EA, 0x06ED),
    (0x070F, 0x070F), // Syriac Abbreviation Mark
    (0x0711, 0x0711),
    (0x0730, 0x074A),
    (0x07A6, 0x07B0), // Thaana
    (0x07EB, 0x07F3), // NKo
    (0x07FD, 0x07FD),
    (0x0816, 0x0819), // Samaritan
    (0x081B, 0x0823),
    (0x0825, 0x0827),
    (0x0829, 0x082D),
    (0x0859, 0x085B), // Mandaic
    (0x0898, 0x089F), // Arabic Extended-B
    (0x08CA, 0x08E1), // Arabic Extended-A
    (0x08E3, 0x0902), // Arabic Extended-A + Devanagari
    (0x093A, 0x093A),
    (0x093C, 0x093C),
    (0x0941, 0x0948),
    (0x094D, 0x094D),
    (0x0951, 0x0957),
    (0x0962, 0x0963),
    (0x0981, 0x0981), // Bengali
    (0x09BC, 0x09BC),
    (0x09C1, 0x09C4),
    (0x09CD, 0x09CD),
    (0x09E2, 0x09E3),
    (0x09FE, 0x09FE),
    (0x0A01, 0x0A02), // Gurmukhi
    (0x0A3C, 0x0A3C),
    (0x0A41, 0x0A42),
    (0x0A47, 0x0A48),
    (0x0A4B, 0x0A4D),
    (0x0A51, 0x0A51),
    (0x0A70, 0x0A71),
    (0x0A75, 0x0A75),
    (0x0A81, 0x0A82), // Gujarati
    (0x0ABC, 0x0ABC),
    (0x0AC1, 0x0AC5),
    (0x0AC7, 0x0AC8),
    (0x0ACD, 0x0ACD),
    (0x0AE2, 0x0AE3),
    (0x0AFA, 0x0AFF),
    (0x0B01, 0x0B01), // Oriya
    (0x0B3C, 0x0B3C),
    (0x0B3F, 0x0B3F),
    (0x0B41, 0x0B44),
    (0x0B4D, 0x0B4D),
    (0x0B55, 0x0B56),
    (0x0B62, 0x0B63),
    (0x0B82, 0x0B82), // Tamil
    (0x0BC0, 0x0BC0),
    (0x0BCD, 0x0BCD),
    (0x0C00, 0x0C00), // Telugu
    (0x0C04, 0x0C04),
    (0x0C3C, 0x0C3C),
    (0x0C3E, 0x0C40),
    (0x0C46, 0x0C48),
    (0x0C4A, 0x0C4D),
    (0x0C55, 0x0C56),
    (0x0C62, 0x0C63),
    (0x0C81, 0x0C81), // Kannada
    (0x0CBC, 0x0CBC),
    (0x0CBF, 0x0CBF),
    (0x0CC6, 0x0CC6),
    (0x0CCC, 0x0CCD),
    (0x0CE2, 0x0CE3),
    (0x0D00, 0x0D01), // Malayalam
    (0x0D3B, 0x0D3C),
    (0x0D41, 0x0D44),
    (0x0D4D, 0x0D4D),
    (0x0D62, 0x0D63),
    (0x0D81, 0x0D81), // Sinhala
    (0x0DCA, 0x0DCA),
    (0x0DD2, 0x0DD4),
    (0x0DD6, 0x0DD6),
    (0x0E31, 0x0E31), // Thai
    (0x0E34, 0x0E3A),
    (0x0E47, 0x0E4E),
    (0x0EB1, 0x0EB1), // Lao
    (0x0EB4, 0x0EBC),
    (0x0EC8, 0x0ECE),
    (0x0F18, 0x0F19), // Tibetan
    (0x0F35, 0x0F35),
    (0x0F37, 0x0F37),
    (0x0F39, 0x0F39),
    (0x0F71, 0x0F7E),
    (0x0F80, 0x0F84),
    (0x0F86, 0x0F87),
    (0x0F8D, 0x0F97),
    (0x0F99, 0x0FBC),
    (0x0FC6, 0x0FC6),
    (0x102D, 0x1030), // Myanmar
    (0x1032, 0x1037),
    (0x1039, 0x103A),
    (0x103D, 0x103E),
    (0x1058, 0x1059),
    (0x105E, 0x1060),
    (0x1071, 0x1074),
    (0x1082, 0x1082),
    (0x1085, 0x1086),
    (0x108D, 0x108D),
    (0x109D, 0x109D),
    (0x1160, 0x11FF), // Hangul Jamo medial vowels & trailing consonants
    (0x135D, 0x135F), // Ethiopic
    (0x1712, 0x1714), // Tagalog
    (0x1732, 0x1733), // Hanunoo
    (0x1752, 0x1753), // Buhid
    (0x1772, 0x1773), // Tagbanwa
    (0x17B4, 0x17B5), // Khmer
    (0x17B7, 0x17BD),
    (0x17C6, 0x17C6),
    (0x17C9, 0x17D3),
    (0x17DD, 0x17DD),
    (0x180B, 0x180F), // Mongolian Free Variation Selectors
    (0x1885, 0x1886),
    (0x18A9, 0x18A9),
    (0x1AB0, 0x1AFF), // Combining Diacritical Marks Extended
    (0x1DC0, 0x1DFF), // Combining Diacritical Marks Supplement
    (0x200B, 0x200F), // ZWSP, ZWNJ, ZWJ, LRM, RLM
    (0x202A, 0x202E), // Bidi embedding/override
    (0x2060, 0x2064), // Word Joiner & invisible math operators
    (0x2066, 0x206F), // Bidi isolates & deprecated format chars
    (0x20D0, 0x20FF), // Combining Diacritical Marks for Symbols
    (0x2CEF, 0x2CF1), // Coptic
    (0x2D7F, 0x2D7F), // Tifinagh
    (0x2DE0, 0x2DFF), // Cyrillic Extended-A
    (0x302A, 0x302D), // Ideographic Tone Marks
    (0x3099, 0x309A), // Combining Katakana-Hiragana Voiced Sound Marks
    (0xA66F, 0xA672), // Cyrillic Extended-B
    (0xA674, 0xA67D),
    (0xA69E, 0xA69F),
    (0xA6F0, 0xA6F1), // Bamum
    (0xA802, 0xA802), // Syloti Nagri
    (0xA806, 0xA806),
    (0xA80B, 0xA80B),
    (0xA825, 0xA826),
    (0xA82C, 0xA82C),
    (0xA8C4, 0xA8C5),
    (0xA8E0, 0xA8F1),
    (0xA8FF, 0xA8FF),
    (0xD7B0, 0xD7FF), // Hangul Jamo Extended-B
    (0xFE00, 0xFE0F), // Variation Selectors
    (0xFE20, 0xFE2F), // Combining Half Marks
    (0xFEFF, 0xFEFF), // Zero Width No-Break Space / BOM
    (0xFFF9, 0xFFFB), // Interlinear Annotation Controls
    (0x101FD, 0x101FD),
    (0x102E0, 0x102E0),
    (0x10376, 0x1037A),
    (0x10A01, 0x10A03),
    (0x10A05, 0x10A06),
    (0x10A0C, 0x10A0F),
    (0x10A38, 0x10A3A),
    (0x10A3F, 0x10A3F),
    (0x11001, 0x11001),
    (0x11038, 0x11046),
    (0x1107F, 0x11081),
    (0x110B3, 0x110B6),
    (0x110B9, 0x110BA),
    (0x1D167, 0x1D169), // Musical Symbols combining marks
    (0x1D173, 0x1D182),
    (0x1D185, 0x1D18B),
    (0x1D1AA, 0x1D1AD),
    (0x1D242, 0x1D244),
    (0xE0001, 0xE0001), // Language Tag
    (0xE0020, 0xE007F), // Tag characters
    (0xE0100, 0xE01EF), // Variation Selectors Supplement
];

/// Sorted, non-overlapping inclusive ranges of double-width (2-cell) Unicode codepoints
/// (East Asian Wide/Fullwidth, CJK, Hangul, and standard Emoji blocks).
const WIDE_RANGES: &[(u32, u32)] = &[
    (0x1100, 0x115F),   // Hangul Jamo Leading Consonants
    (0x231A, 0x231B),   // Watch, Hourglass
    (0x2329, 0x232A),   // Left/Right-Pointing Angle Bracket
    (0x23E9, 0x23EC),   // Fast-forward/rewind/up/down emoji
    (0x23F0, 0x23F0),   // Alarm Clock
    (0x23F3, 0x23F3),   // Hourglass Not Done
    (0x25FD, 0x25FE),   // Medium Small Squares
    (0x2614, 0x2615),   // Umbrella, Hot Beverage
    (0x2648, 0x2653),   // Zodiac Signs
    (0x267F, 0x267F),   // Wheelchair Symbol
    (0x2693, 0x2693),   // Anchor
    (0x26A1, 0x26A1),   // High Voltage
    (0x26AA, 0x26AB),   // White/Black Circle
    (0x26BD, 0x26BE),   // Soccer Ball, Baseball
    (0x26C4, 0x26C5),   // Snowman, Sun Behind Cloud
    (0x26CE, 0x26CE),   // Ophiuchus
    (0x26D4, 0x26D4),   // No Entry
    (0x26EA, 0x26EA),   // Church
    (0x26F2, 0x26F3),   // Fountain, Flag in Hole
    (0x26F5, 0x26F5),   // Sailboat
    (0x26FA, 0x26FA),   // Tent
    (0x26FD, 0x26FD),   // Fuel Pump
    (0x2705, 0x2705),   // Check Mark Button
    (0x270A, 0x270B),   // Raised Fist/Hand
    (0x2728, 0x2728),   // Sparkles
    (0x274C, 0x274C),   // Cross Mark
    (0x274E, 0x274E),   // Cross Mark Button
    (0x2753, 0x2755),   // Question/Exclamation Ornaments
    (0x2757, 0x2757),   // Exclamation Mark
    (0x2795, 0x2797),   // Plus/Minus/Divide
    (0x27B0, 0x27B0),   // Curly Loop
    (0x27BF, 0x27BF),   // Double Curly Loop
    (0x2B1B, 0x2B1C),   // Black/White Large Square
    (0x2B50, 0x2B50),   // Star
    (0x2B55, 0x2B55),   // Hollow Red Circle
    (0x2E80, 0x303E),   // CJK Radicals, Kangxi, IDC, CJK Symbols & Punctuation
    (0x3041, 0x33FF),   // Hiragana, Katakana, Bopomofo, Hangul Compat, Enclosed/Compat CJK
    (0x3400, 0x4DBF),   // CJK Unified Ideographs Extension A
    (0x4E00, 0xA4CF),   // CJK Unified Ideographs & Yi Syllables/Radicals
    (0xA960, 0xA97F),   // Hangul Jamo Extended-A
    (0xAC00, 0xD7A3),   // Hangul Syllables
    (0xF900, 0xFAFF),   // CJK Compatibility Ideographs
    (0xFE10, 0xFE19),   // Vertical Forms
    (0xFE30, 0xFE6F),   // CJK Compatibility Forms & Small Form Variants
    (0xFF01, 0xFF60),   // Fullwidth ASCII & Punctuation
    (0xFFE0, 0xFFE6),   // Fullwidth Currency & Symbols
    (0x16FE0, 0x16FE4), // Ideographic Symbols & Punctuation
    (0x17000, 0x187F7), // Tangut
    (0x18800, 0x18CD5), // Tangut Components & Khitan Small Script
    (0x18D00, 0x18D08), // Tangut Supplement
    (0x1AFF0, 0x1B2FF), // Kana Extended-B, Kana Supplement, Kana Extended-A, Nushu
    (0x1F004, 0x1F004), // Mahjong Red Dragon
    (0x1F0CF, 0x1F0CF), // Playing Card Black Joker
    (0x1F18E, 0x1F18E), // Negative Squared AB
    (0x1F191, 0x1F19A), // Squared CL..VS
    (0x1F200, 0x1F2FF), // Enclosed Ideographic Supplement
    (0x1F300, 0x1F64F), // Misc Symbols & Pictographs, Emoticons
    (0x1F680, 0x1F6FF), // Transport & Map Symbols
    (0x1F7E0, 0x1F7EB), // Geometric Shapes Extended (colored circles/squares)
    (0x1F900, 0x1F9FF), // Supplemental Symbols & Pictographs
    (0x1FA70, 0x1FAFF), // Symbols & Pictographs Extended-A
    (0x20000, 0x2FFFD), // CJK Unified Ideographs Extensions B–F
    (0x30000, 0x3FFFD), // CJK Unified Ideographs Extensions G–I
];

#[inline]
fn in_ranges(cp: u32, ranges: &[(u32, u32)]) -> bool {
    ranges
        .binary_search_by(|&(start, end)| {
            if cp < start {
                Ordering::Greater
            } else if cp > end {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        })
        .is_ok()
}

/// Returns the terminal cell display width (`0`, `1`, or `2`) for a Unicode scalar value.
#[inline]
pub fn char_width(ch: char) -> usize {
    let cp = ch as u32;
    if (0x20..0x7F).contains(&cp) {
        return 1;
    }
    if in_ranges(cp, ZERO_WIDTH_RANGES) {
        return 0;
    }
    if in_ranges(cp, WIDE_RANGES) {
        return 2;
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_tables_are_strictly_sorted_and_disjoint() {
        for table in [ZERO_WIDTH_RANGES, WIDE_RANGES] {
            for (i, &(start, end)) in table.iter().enumerate() {
                assert!(start <= end, "inverted range at index {i}: ({start:#x}, {end:#x})");
                if i > 0 {
                    let prev_end = table[i - 1].1;
                    assert!(
                        prev_end < start,
                        "overlapping/unsorted range at index {i}: prev_end={prev_end:#x} >= start={start:#x}"
                    );
                }
            }
        }
    }

    #[test]
    fn classifies_ascii_zero_width_wide_and_box_chars() {
        assert_eq!(char_width('A'), 1);
        assert_eq!(char_width(' '), 1);
        assert_eq!(char_width('─'), 1);
        assert_eq!(char_width('┌'), 1);
        assert_eq!(char_width('\u{0301}'), 0); // Combining acute accent
        assert_eq!(char_width('\u{200D}'), 0); // ZWJ
        assert_eq!(char_width('\u{200C}'), 0); // ZWNJ
        assert_eq!(char_width('\u{FE0F}'), 0); // Variation Selector-16
        assert_eq!(char_width('\u{3099}'), 0); // Combining Katakana voiced mark
        assert_eq!(char_width('中'), 2);
        assert_eq!(char_width('한'), 2);
        assert_eq!(char_width('Ａ'), 2);
        assert_eq!(char_width('😀'), 2);
        assert_eq!(char_width('🚀'), 2);
    }
}
