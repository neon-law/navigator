//! The JSON wire shape of every collection read: the request parsed by
//! [`store::listing::ListParams`] and one page answered as
//! `{ "data": [...], "links": { "self", "next", "prev" }, "meta": { "page": { "size", "offset", "total" } } }`.
//! `offset` and `total` are present on a `page[offset]` read.
//! `next` and `prev` are absent at either end of the list.

use axum::Json;
use serde::Serialize;
use store::listing::{ListParams, ListSpec, Page};

use crate::api::ApiError;

/// Parse a collection request's raw query string against its spec.
///
/// # Errors
///
/// [`ApiError::ListInvalid`] (a 400) for an unadvertised filter or sort
/// field, an out-of-range `page[size]`, or a stale cursor.
pub fn parse(raw: Option<&str>, spec: &ListSpec) -> Result<ListParams, ApiError> {
    ListParams::parse(raw.unwrap_or(""), spec).map_err(ApiError::ListInvalid)
}

/// The page as a JSON:API-shaped document whose links repeat the request's
/// filters, sort, and size.
pub fn document<T: Serialize>(
    path: &str,
    params: &ListParams,
    page: &Page<T>,
) -> Json<serde_json::Value> {
    let link = |cursor: Option<(&str, &str)>, offset: Option<u64>| {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for (member, value) in &params.filters {
            query.append_pair(&format!("filter[{member}]"), value);
        }
        query.append_pair("sort", &params.sort_param());
        query.append_pair("page[size]", &params.size.to_string());
        if let Some(offset) = offset {
            query.append_pair("page[offset]", &offset.to_string());
        }
        if let Some((member, value)) = cursor {
            query.append_pair(member, value);
        }
        format!("{path}?{}", query.finish())
    };
    let mut links = serde_json::Map::new();
    if let Some(offset) = params.offset {
        let size = u64::from(params.size);
        let total = page.total.unwrap_or(0);
        links.insert("self".into(), link(None, Some(offset)).into());
        if offset.saturating_add(size) < total {
            links.insert(
                "next".into(),
                link(None, Some(offset.saturating_add(size))).into(),
            );
        }
        if offset > 0 {
            links.insert(
                "prev".into(),
                link(None, Some(offset.saturating_sub(size))).into(),
            );
        }
    } else {
        links.insert("self".into(), link(None, None).into());
        if let Some(next) = &page.next {
            links.insert(
                "next".into(),
                link(Some(("page[after]", next)), None).into(),
            );
        }
        if let Some(prev) = &page.prev {
            links.insert(
                "prev".into(),
                link(Some(("page[before]", prev)), None).into(),
            );
        }
    }
    let mut meta = serde_json::json!({ "size": params.size });
    if let Some(offset) = params.offset {
        meta["offset"] = offset.into();
        meta["total"] = page.total.unwrap_or(0).into();
    }
    Json(serde_json::json!({
        "data": &page.items,
        "links": links,
        "meta": { "page": meta },
    }))
}

#[cfg(test)]
mod tests {
    use super::{document, parse};
    use crate::api::ApiError;
    use store::listing::{ListError, ListSpec, Page};

    const SPEC: ListSpec = ListSpec {
        filters: &["name"],
        sorts: &["name", "email"],
        default_sort: &[("name", false)],
    };

    #[test]
    fn an_unadvertised_filter_or_an_out_of_range_page_is_refused() {
        for (query, expected) in [
            (
                "filter[role]=owner",
                ListError::UnknownFilter("role".into()),
            ),
            ("sort=role", ListError::UnknownSort("role".into())),
            ("page[size]=0", ListError::PageSize),
            ("page[after]=stale", ListError::Cursor),
        ] {
            let refused = parse(Some(query), &SPEC).map(|_| ());
            assert!(
                matches!(&refused, Err(ApiError::ListInvalid(error)) if *error == expected),
                "{query} must be refused, got {refused:?}"
            );
        }
        assert!(parse(None, &SPEC).unwrap().filters.is_empty());
    }

    #[test]
    fn every_link_repeats_the_request_and_only_existing_neighbours_are_linked() {
        let params = parse(Some("filter[name]=Ada+L&sort=-email&page[size]=2"), &SPEC).unwrap();
        let middle = Page {
            items: vec!["a", "b"],
            next: Some("n1".into()),
            prev: Some("p1".into()),
            total: None,
        };
        let body = document("/app/api/people", &params, &middle).0;
        let repeated = "/app/api/people?filter%5Bname%5D=Ada+L&sort=-email&page%5Bsize%5D=2";
        assert_eq!(body["data"], serde_json::json!(["a", "b"]));
        assert_eq!(body["meta"]["page"]["size"], 2);
        assert_eq!(body["links"]["self"], repeated);
        assert_eq!(
            body["links"]["next"],
            format!("{repeated}&page%5Bafter%5D=n1")
        );
        assert_eq!(
            body["links"]["prev"],
            format!("{repeated}&page%5Bbefore%5D=p1")
        );

        let only = Page::<&str> {
            items: Vec::new(),
            next: None,
            prev: None,
            total: None,
        };
        let links = &document("/app/api/people", &params, &only).0["links"];
        assert_eq!(links.as_object().unwrap().len(), 1, "{links}");
    }

    #[test]
    fn an_offset_read_links_its_neighbours_by_offset_and_reports_the_total() {
        let params = parse(Some("page[size]=2&page[offset]=2"), &SPEC).unwrap();
        let middle = Page {
            items: vec!["c", "d"],
            next: None,
            prev: None,
            total: Some(5),
        };
        let body = document("/app/api/people", &params, &middle).0;
        let base = "/app/api/people?sort=name&page%5Bsize%5D=2";
        assert_eq!(body["links"]["self"], format!("{base}&page%5Boffset%5D=2"));
        assert_eq!(body["links"]["next"], format!("{base}&page%5Boffset%5D=4"));
        assert_eq!(body["links"]["prev"], format!("{base}&page%5Boffset%5D=0"));
        assert_eq!(body["meta"]["page"]["offset"], 2);
        assert_eq!(body["meta"]["page"]["total"], 5);

        let first = parse(Some("page[size]=2&page[offset]=0"), &SPEC).unwrap();
        let last = Page::<&str> {
            items: vec!["a"],
            next: None,
            prev: None,
            total: Some(1),
        };
        let links = &document("/app/api/people", &first, &last).0["links"];
        assert_eq!(links.as_object().unwrap().len(), 1, "{links}");
    }
}
