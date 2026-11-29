//! Prev / next pagination as a Dioxus component (issue #641, Phase 2).
//!
//! Pagination lives in the JSON:API offset parameter `page[offset]` (rows
//! skipped, snapped to the page size). Every pager says "Page X of Y" and
//! shows that offset. Links are real anchors so paging works before hydration.
//! The boundary pages render the unreachable side as a non-anchor
//! `aria-disabled` span. A one-page list still names its page and offset.
//! Styled by the Dioxus Components theme (`.nav-pagination`).

use std::fmt::Write as _;

use dioxus::prelude::*;
use serde::Deserialize;

/// The query parameter a single table writes. A second table on the same URL
/// uses its own member, such as `page[deadline_offset]`.
pub const OFFSET_PARAM: &str = "page[offset]";

/// Where a requested offset lands. `offset` is snapped down to a multiple of
/// `page_size` and clamped to the last page. `page` is 1-indexed. An empty
/// list is page 1 of 1 at offset 0.
#[must_use]
pub fn position(requested_offset: u64, page_size: u64, total_rows: u64) -> (u64, u64, u64) {
    let page_size = page_size.max(1);
    let total_pages = total_rows.div_ceil(page_size).max(1);
    let max_offset = total_pages.saturating_sub(1).saturating_mul(page_size);
    let offset = requested_offset
        .saturating_div(page_size)
        .saturating_mul(page_size)
        .min(max_offset);
    let page = offset / page_size + 1;
    (offset, page, total_pages)
}

/// A missing, blank, or non-numeric offset is "start at the first row".
pub fn deserialize_lenient_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(raw.and_then(|value| value.trim().parse::<u64>().ok()))
}

/// A prev/next strip with "Page X of Y" and the row offset. `current` is
/// clamped to `1..=total`. `extra_query` (the active sort, filters, and any
/// other table's offset) rides on every page link. `page_param` names the
/// offset parameter this pager writes, defaulting to [`OFFSET_PARAM`].
#[component]
pub fn Pagination(
    current: u32,
    total: u32,
    page_size: u32,
    base_path: String,
    #[props(default)] extra_query: Vec<(String, String)>,
    #[props(default)] page_param: Option<String>,
) -> Element {
    let total = total.max(1);
    let page_size = page_size.max(1);
    let page_param = page_param.unwrap_or_else(|| OFFSET_PARAM.to_string());
    let current = current.clamp(1, total);
    let offset_of =
        |page: u32| u64::from(page.saturating_sub(1)).saturating_mul(u64::from(page_size));
    let href = |page: u32| page_href(&base_path, offset_of(page), &extra_query, &page_param);
    let offset = offset_of(current);
    rsx! {
        nav { class: "nav-pagination", "aria-label": "Pagination",
            ul { class: "nav-pagination__list",
                if current > 1 {
                    li { class: "nav-pagination__item",
                        a { class: "nav-pagination__link", href: "{href(current - 1)}", rel: "prev", "Previous" }
                    }
                } else {
                    li { class: "nav-pagination__item nav-pagination__item--disabled", "aria-disabled": "true",
                        span { class: "nav-pagination__link", "Previous" }
                    }
                }
                li { class: "nav-pagination__item", "aria-current": "page",
                    span { class: "nav-pagination__status", "Page {current} of {total}" }
                }
                li { class: "nav-pagination__item",
                    span { class: "nav-pagination__offset", "Offset {offset}" }
                }
                if current < total {
                    li { class: "nav-pagination__item",
                        a { class: "nav-pagination__link", href: "{href(current + 1)}", rel: "next", "Next" }
                    }
                } else {
                    li { class: "nav-pagination__item nav-pagination__item--disabled", "aria-disabled": "true",
                        span { class: "nav-pagination__link", "Next" }
                    }
                }
            }
        }
    }
}

/// Build a `page[offset]` href that preserves `extra_query` in alphabetized,
/// url-encoded order. The offset parameter is appended last.
fn page_href(
    base_path: &str,
    offset: u64,
    extra_query: &[(String, String)],
    page_param: &str,
) -> String {
    let mut pairs: Vec<(&str, &str)> = extra_query
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    pairs.sort_by_key(|(key, _)| *key);
    let mut parts: Vec<String> = pairs
        .into_iter()
        .map(|(key, value)| format!("{}={}", urlencode(key), urlencode(value)))
        .collect();
    parts.push(format!("{}={offset}", urlencode(page_param)));
    format!("{base_path}?{}", parts.join("&"))
}

/// Minimal url-encoder for query keys and values (same rules as the data table's).
fn urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let safe = matches!(byte,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9'
            | b'-' | b'_' | b'.' | b'~' | b',');
        if safe {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssr(app: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn a_single_page_still_names_its_page_and_offset() {
        fn app() -> Element {
            rsx! { Pagination { current: 1, total: 1, page_size: 10, base_path: "/preview/table".to_string() } }
        }
        let html = ssr(app);
        assert!(html.contains("Page 1 of 1"), "{html}");
        assert!(html.contains("Offset 0"), "{html}");
        assert!(!html.contains("href="), "{html}");
    }

    #[test]
    fn first_page_disables_previous_and_links_the_next_offset() {
        fn app() -> Element {
            rsx! { Pagination { current: 1, total: 3, page_size: 10, base_path: "/preview/table".to_string() } }
        }
        let html = ssr(app);
        assert!(html.contains(r#"aria-disabled="true""#), "{html}");
        assert!(
            html.contains(r#"href="/preview/table?page%5Boffset%5D=10""#),
            "{html}"
        );
        assert!(html.contains("Page 1 of 3"), "{html}");
        assert!(html.contains("Offset 0"), "{html}");
    }

    #[test]
    fn last_page_disables_next_and_links_the_previous_offset() {
        fn app() -> Element {
            rsx! { Pagination { current: 3, total: 3, page_size: 10, base_path: "/preview/table".to_string() } }
        }
        let html = ssr(app);
        assert!(
            html.contains(r#"href="/preview/table?page%5Boffset%5D=10""#),
            "{html}"
        );
        assert!(html.contains("Page 3 of 3"), "{html}");
        assert!(html.contains("Offset 20"), "{html}");
        assert!(
            html.contains(r#"<span class="nav-pagination__link">Next</span>"#),
            "{html}"
        );
    }

    #[test]
    fn middle_page_links_both_offsets() {
        fn app() -> Element {
            rsx! { Pagination { current: 2, total: 4, page_size: 25, base_path: "/preview/table".to_string() } }
        }
        let html = ssr(app);
        assert!(
            html.contains(r#"href="/preview/table?page%5Boffset%5D=0""#),
            "{html}"
        );
        assert!(
            html.contains(r#"href="/preview/table?page%5Boffset%5D=50""#),
            "{html}"
        );
        assert!(html.contains("Offset 25"), "{html}");
    }

    #[test]
    fn current_above_total_clamps_to_last() {
        fn app() -> Element {
            rsx! { Pagination { current: 99, total: 3, page_size: 10, base_path: "/preview/table".to_string() } }
        }
        let html = ssr(app);
        assert!(html.contains("Page 3 of 3"), "{html}");
        assert!(html.contains("Offset 20"), "{html}");
    }

    #[test]
    fn extra_query_rides_on_every_page_link() {
        fn app() -> Element {
            rsx! {
                Pagination {
                    current: 2,
                    total: 4,
                    page_size: 10,
                    base_path: "/preview".to_string(),
                    extra_query: vec![("sort".to_string(), "-name".to_string())],
                }
            }
        }
        let html = ssr(app);
        assert!(
            html.contains(r#"href="/preview?sort=-name&#38;page%5Boffset%5D=0""#),
            "{html}"
        );
        assert!(
            html.contains(r#"href="/preview?sort=-name&#38;page%5Boffset%5D=20""#),
            "{html}"
        );
    }

    #[test]
    fn a_second_table_keeps_its_own_offset_parameter() {
        fn app() -> Element {
            rsx! {
                Pagination {
                    current: 2,
                    total: 3,
                    page_size: 10,
                    base_path: "/app/lawyer".to_string(),
                    extra_query: vec![("page[offset]".to_string(), "10".to_string())],
                    page_param: Some("page[deadline_offset]".to_string()),
                }
            }
        }
        let html = ssr(app);
        assert!(
            html.contains(
                r#"href="/app/lawyer?page%5Boffset%5D=10&#38;page%5Bdeadline_offset%5D=0""#
            ),
            "{html}"
        );
        assert!(html.contains("Offset 10"), "{html}");
    }

    #[test]
    fn position_snaps_and_clamps() {
        assert_eq!(position(25, 10, 40), (20, 3, 4));
        assert_eq!(position(0, 10, 0), (0, 1, 1));
        assert_eq!(position(9, 10, 100), (0, 1, 10));
    }
}
