//! Text hit-testing and selection geometry over extracted page characters.
//! All coordinates are normalised page coordinates (0..1, origin top-left).

use crate::engine::PageText;

/// Find the character under (or nearest to) a point.
///
/// `aspect` is page height / width, used so distances are isotropic.
/// With `max_dist` set, returns None when nothing is that close (in units of
/// page width), which lets clicks in the margins clear the selection.
pub fn hit_char(text: &PageText, x: f32, y: f32, aspect: f32, max_dist: Option<f32>) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, c) in text.chars.iter().enumerate() {
        if !c.has_area() {
            continue;
        }
        let dx = (c.x0 - x).max(x - c.x1).max(0.0);
        let dy = ((c.y0 - y).max(y - c.y1).max(0.0)) * aspect;
        // Strongly prefer characters on the same line.
        let score = dx + dy * 4.0;
        if best.is_none_or(|(_, s)| score < s) {
            best = Some((i, score));
            if score == 0.0 {
                // Inside the box: pick the left/right half for nicer caret placement.
                break;
            }
        }
    }
    let (i, score) = best?;
    if let Some(m) = max_dist
        && score > m
    {
        return None;
    }
    Some(i)
}

/// Expand an index to the surrounding word.
pub fn word_at(text: &PageText, i: usize) -> (usize, usize) {
    let is_word = |c: char| c.is_alphanumeric() || c == '\'' || c == '’' || c == '-';
    let chars = &text.chars;
    if i >= chars.len() || !is_word(chars[i].ch) {
        return (i, i);
    }
    let mut lo = i;
    while lo > 0 && is_word(chars[lo - 1].ch) {
        lo -= 1;
    }
    let mut hi = i;
    while hi + 1 < chars.len() && is_word(chars[hi + 1].ch) {
        hi += 1;
    }
    (lo, hi)
}

/// Merge the boxes of characters lo..=hi into one rectangle per line.
pub fn selection_rects(text: &PageText, lo: usize, hi: usize) -> Vec<[f32; 4]> {
    let mut out: Vec<[f32; 4]> = Vec::new();
    let hi = hi.min(text.chars.len().saturating_sub(1));
    for c in text.chars.get(lo..=hi).unwrap_or(&[]) {
        if !c.has_area() || c.ch.is_whitespace() && (c.x1 - c.x0) > 0.2 {
            continue;
        }
        let cy = (c.y0 + c.y1) / 2.0;
        if let Some(cur) = out.last_mut() {
            let same_line = cy > cur[1] && cy < cur[3] && c.x0 >= cur[0] - 0.01;
            if same_line {
                cur[0] = cur[0].min(c.x0);
                cur[1] = cur[1].min(c.y0);
                cur[2] = cur[2].max(c.x1);
                cur[3] = cur[3].max(c.y1);
                continue;
            }
        }
        out.push([c.x0, c.y0, c.x1, c.y1]);
    }
    out
}

/// The text of characters lo..=hi, with PDFium's generated line breaks normalised.
pub fn selection_text(text: &PageText, lo: usize, hi: usize) -> String {
    let hi = hi.min(text.chars.len().saturating_sub(1));
    let raw: String = text.chars.get(lo..=hi).unwrap_or(&[]).iter().map(|c| c.ch).collect();
    let mut s = raw.replace("\r\n", "\n").replace('\r', "\n");
    // Join words hyphenated across lines.
    s = s.replace("-\n", "").replace('\u{2}', "");
    s.trim().to_string()
}

/// Is a normalised point inside any of the rectangles?
pub fn point_in_rects(rects: &[[f32; 4]], x: f32, y: f32) -> bool {
    rects.iter().any(|r| x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3])
}

/// Normalise text for find-in-book: lowercase, ligatures expanded, curly quotes
/// straightened, whitespace runs collapsed to one space, and words hyphenated
/// across a line break joined. Each output char maps back to its source index.
fn normalise_for_search(chars: impl Iterator<Item = char>) -> (Vec<char>, Vec<usize>) {
    let src: Vec<char> = chars.collect();
    let mut out: Vec<char> = Vec::with_capacity(src.len());
    let mut map: Vec<usize> = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        let c = src[i];
        // PDFium marks soft hyphens at line ends with U+0002.
        if c == '\u{2}' || c == '\u{ad}' {
            i += 1;
            continue;
        }
        // "exam-\r\nple" -> "example"
        if c == '-' && src.get(i + 1).is_some_and(|n| *n == '\r' || *n == '\n') {
            i += 1;
            while i < src.len() && src[i].is_whitespace() {
                i += 1;
            }
            continue;
        }
        if c.is_whitespace() {
            if out.last().is_some_and(|l| *l != ' ') {
                out.push(' ');
                map.push(i);
            }
            i += 1;
            continue;
        }
        let expanded: &[char] = match c {
            'ﬀ' => &['f', 'f'],
            'ﬁ' => &['f', 'i'],
            'ﬂ' => &['f', 'l'],
            'ﬃ' => &['f', 'f', 'i'],
            'ﬄ' => &['f', 'f', 'l'],
            'ﬅ' | 'ﬆ' => &['s', 't'],
            '‘' | '’' | '‛' | '′' => &['\''],
            '“' | '”' | '„' | '″' => &['"'],
            '‐' | '‑' | '‒' | '–' | '—' => &['-'],
            _ => &[],
        };
        if expanded.is_empty() {
            for l in c.to_lowercase() {
                out.push(l);
                map.push(i);
            }
        } else {
            for &e in expanded {
                out.push(e);
                map.push(i);
            }
        }
        i += 1;
    }
    (out, map)
}

/// All non-overlapping occurrences of `query` on the page, as inclusive
/// (lo, hi) character ranges suitable for [`selection_rects`].
pub fn find_matches(text: &PageText, query: &str) -> Vec<(usize, usize)> {
    let (needle, _) = normalise_for_search(query.trim().chars());
    if needle.is_empty() {
        return Vec::new();
    }
    let (hay, map) = normalise_for_search(text.chars.iter().map(|c| c.ch));
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()] == needle[..] {
            out.push((map[i], map[i + needle.len() - 1]));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::TextChar;

    fn page(s: &str) -> PageText {
        let chars = s
            .chars()
            .enumerate()
            .map(|(i, ch)| TextChar { ch, x0: i as f32, y0: 0., x1: i as f32 + 1., y1: 1. })
            .collect();
        PageText { chars, links: Vec::new() }
    }

    #[test]
    fn finds_case_insensitive_across_lines_and_ligatures() {
        let t = page("The ﬁrst Example,\r\nan exam-\r\nple of  example");
        assert_eq!(find_matches(&t, "first"), vec![(4, 7)]);
        assert_eq!(find_matches(&t, "EXAMPLE").len(), 3);
        assert_eq!(find_matches(&t, "example, an"), vec![(9, 20)]);
        assert_eq!(find_matches(&t, "of example").len(), 1);
        assert!(find_matches(&t, "  ").is_empty());
    }
}
