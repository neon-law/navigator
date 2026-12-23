//! Cut a document's pages into passages small enough to search and quote.

use crate::pages::Page;

/// The most characters one passage holds: a few paragraphs, well inside an
/// embedding model's input limit.
pub const MAX_CHARS: usize = 1_200;
/// How much of a passage the next one repeats, so an answer that straddles
/// the cut is whole in one of them.
const OVERLAP: usize = 200;

/// One passage and where it sits. Offsets count characters within the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    pub page: Option<u32>,
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// Every passage of `pages` in reading order. A passage never crosses a
/// page, so each hit names the one page to open.
#[must_use]
pub fn cut(pages: &[Page]) -> Vec<Passage> {
    let mut passages = Vec::new();
    for page in pages {
        let chars: Vec<char> = page.text.chars().collect();
        let mut start = 0;
        while start < chars.len() {
            let end = boundary(&chars, start);
            let text: String = chars[start..end].iter().collect();
            if text.chars().any(char::is_alphanumeric) {
                passages.push(Passage {
                    page: page.number,
                    start,
                    end,
                    text: text.trim().to_owned(),
                });
            }
            if end == chars.len() {
                break;
            }
            start = end - OVERLAP;
        }
    }
    passages
}

/// Where the passage starting at `start` ends: the last paragraph, sentence,
/// or word break in its second half, else the size limit.
fn boundary(chars: &[char], start: usize) -> usize {
    let limit = start + MAX_CHARS;
    if limit >= chars.len() {
        return chars.len();
    }
    let floor = start + MAX_CHARS / 2;
    let last = |is_break: fn(char, char) -> bool| {
        (floor..limit)
            .rev()
            .find(|&at| is_break(chars[at - 1], chars[at]))
    };
    last(|before, at| before == '\n' && at == '\n')
        .or_else(|| last(|before, at| matches!(before, '.' | '?' | '!') && at.is_whitespace()))
        .or_else(|| last(|_, at| at.is_whitespace()))
        .unwrap_or(limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(number: u32, text: &str) -> Page {
        Page {
            number: Some(number),
            text: text.into(),
        }
    }

    #[test]
    fn passages_keep_their_page_and_offsets_and_overlap() {
        let long = "One sentence of the lease. ".repeat(120);
        let pages = [page(1, "Short page."), page(2, "  \n"), page(3, &long)];
        let passages = cut(&pages);
        assert_eq!(passages[0].page, Some(1));
        assert!(passages[1..].iter().all(|passage| passage.page == Some(3)));
        for passage in &passages[1..] {
            let source: String = long
                .chars()
                .skip(passage.start)
                .take(passage.end - passage.start)
                .collect();
            assert_eq!(source.trim(), passage.text);
            assert!(passage.end - passage.start <= MAX_CHARS);
        }
        assert!(passages[1].text.ends_with('.'));
        assert!(passages[2].start < passages[1].end);
        assert_eq!(passages.last().unwrap().end, long.chars().count());
    }

    #[test]
    fn a_run_with_no_break_is_cut_at_the_limit() {
        let passages = cut(&[page(1, &"é".repeat(MAX_CHARS + 10))]);
        assert_eq!(passages[0].end, MAX_CHARS);
        assert_eq!(passages.len(), 2);
    }
}
