//! `CommonMark` → HTML rendering for static prose pages.
//!
//! Prose bodies live in each deployment's own `content/<slug>.md` (loaded via
//! `include_str!` by the brand crate — e.g. `neon/content`) and
//! pass through [`render`]. The result is a HTML string a caller drops into its
//! content slot.

use std::collections::BTreeMap;

use pulldown_cmark::{html, CodeBlockKind, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::components::code;

/// The `CommonMark` rendering of `src` with image sources routed through the
/// asset seam, before the code-frame decoration. A caller that sanitizes
/// author HTML does so here, then decorates.
#[must_use]
pub fn render_markdown_html(src: &str) -> String {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_FOOTNOTES);
    // Route every image `src` through the asset seam so content authors
    // write a repo-relative path (`img/thanks-apple/foo.jpg`) that
    // resolves to the `/public` mount in dev and the photo CDN bucket
    // (`NAVIGATOR_ASSET_BASE_URL`) in production. Image bytes live in
    // GCS, never in the repo (`/server/public/img/` is gitignored).
    //
    // An image that is not already inside a link becomes a link to its own
    // source, so a cropped collage tile opens the full, uncropped photo.
    let mut link_depth = 0usize;
    let mut linked_image = false;
    let parser = Parser::new_ext(src, opts).flat_map(move |event| match event {
        Event::Start(Tag::Link { .. }) => {
            link_depth += 1;
            vec![event]
        }
        Event::End(TagEnd::Link) => {
            link_depth -= 1;
            vec![event]
        }
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => {
            let dest_url: CowStr = crate::assets::rewrite_image_src(&dest_url).into();
            let image = Event::Start(Tag::Image {
                link_type,
                dest_url: dest_url.clone(),
                title,
                id,
            });
            linked_image = link_depth == 0;
            if linked_image {
                vec![
                    Event::Start(Tag::Link {
                        link_type: LinkType::Inline,
                        dest_url,
                        title: CowStr::Borrowed(""),
                        id: CowStr::Borrowed(""),
                    }),
                    image,
                ]
            } else {
                vec![image]
            }
        }
        Event::End(TagEnd::Image) if linked_image => {
            linked_image = false;
            vec![event, Event::End(TagEnd::Link)]
        }
        other => vec![other],
    });
    let mut out = String::new();
    html::push_html(&mut out, parser);
    out
}

/// Render authored Post Markdown for the public article and authorized preview.
#[must_use]
pub fn render_post(src: &str) -> String {
    code::frame_code_blocks(
        &ammonia::Builder::default()
            .add_generic_attributes(["class"])
            .clean(&render_markdown_html(src))
            .to_string(),
    )
}

/// Render document Markdown for a browser or mail client. Only Markdown
/// contributes markup, apart from the signing fields added by the renderer.
#[must_use]
pub fn render_document(src: &str) -> String {
    render_document_with_signers(src, &BTreeMap::new())
}

/// Render a document with names for its pinned signers.
#[must_use]
pub fn render_document_with_signers(src: &str, signer_names: &BTreeMap<String, String>) -> String {
    render_document_events(src, None, signer_names)
}

/// Render the same document with each top-level block made into a reading step.
pub(crate) fn render_document_steps(src: &str, section: impl Fn(usize) -> String) -> String {
    render_document_events(src, Some(&section), &BTreeMap::new())
}

fn render_document_events(
    src: &str,
    section: Option<&dyn Fn(usize) -> String>,
    signer_names: &BTreeMap<String, String>,
) -> String {
    let base = url::Url::parse("https://example.invalid")
        .expect("invariant: constant document link base is a valid URL");
    let safe_destination = |destination: &mut CowStr<'_>| {
        if !base
            .join(destination)
            .is_ok_and(|url| matches!(url.scheme(), "https" | "http" | "mailto" | "tel"))
        {
            *destination = CowStr::Borrowed("#");
        }
    };
    let mut out = String::new();
    let events = word::paper::document_events(src)
        .filter_map(|event| {
            Some(match event {
                Event::Html(raw) | Event::InlineHtml(raw) if raw.trim().starts_with("<!--") => {
                    return None
                }
                Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
                Event::SoftBreak => Event::Text(CowStr::Borrowed(" ")),
                Event::Start(mut tag) => {
                    match &mut tag {
                        Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                            safe_destination(dest_url);
                        }
                        _ => {}
                    }
                    Event::Start(tag)
                }
                event => event,
            })
        })
        .flat_map(|event| document_fields(event, signer_names));
    if let Some(section) = section {
        let mut depth = 0;
        let mut index = 0;
        let mut blocks = Vec::new();
        for event in events {
            if depth == 0 {
                blocks.push(Event::Html(section(index).into()));
                index += 1;
            }
            match event {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth -= 1,
                _ => {}
            }
            blocks.push(event);
            if depth == 0 {
                blocks.push(Event::Html("</section>\n".into()));
            }
        }
        html::push_html(&mut out, blocks.into_iter());
    } else {
        html::push_html(&mut out, events);
    }
    out
}

fn document_fields<'a>(
    event: Event<'a>,
    signer_names: &BTreeMap<String, String>,
) -> Vec<Event<'a>> {
    let Event::Text(text) = event else {
        return vec![event];
    };
    let fields = rules::f107::signature_placeholders(&text);
    if fields.is_empty() {
        return vec![Event::Text(text)];
    }
    let mut result = Vec::new();
    let mut start = 0;
    for field in fields {
        if !rules::f107::F107SignaturePlaceholders::FIELDS.contains(&field.field.as_str())
            || !field
                .signer
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            continue;
        }
        let role = field.signer.replace(['-', '_'], " ");
        let mut letters = role.chars();
        let Some(first) = letters.next() else {
            continue;
        };
        result.push(Event::Text(text[start..field.offset].to_owned().into()));
        let label = signer_names
            .get(&field.signer)
            .filter(|_| field.field == "signature")
            .cloned()
            .unwrap_or_else(|| {
                format!(
                    "{}{} {}",
                    first.to_ascii_uppercase(),
                    letters.as_str(),
                    field.field
                )
            });
        result.push(Event::InlineHtml(
            "<span class=\"notation-signing-field\">".into(),
        ));
        result.push(Event::Text(label.into()));
        result.push(Event::InlineHtml("</span>".into()));
        start = field.end;
    }
    result.push(Event::Text(text[start..].to_owned().into()));
    result
}

#[test]
fn a_pinned_signer_name_is_escaped_inside_the_signature_field() {
    let signers = BTreeMap::from([("manager".into(), "Synthetic <Signer>".into())]);
    let html = render_document_with_signers("{{manager.signature}}", &signers);
    assert!(
        html.contains(r#"<span class="notation-signing-field">Synthetic &lt;Signer&gt;</span>"#)
    );
    assert!(!html.contains("<Signer>"));
}

fn markdown_options() -> Options {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_FOOTNOTES);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts
}

/// Render a `CommonMark` string to HTML.
///
/// Enables tables, strikethrough, footnotes, and task lists so authored
/// markdown matches what the workspace's own linter accepts.
#[must_use]
pub fn render(src: &str) -> String {
    let parser = Parser::new_ext(src, markdown_options());
    let mut out = String::new();
    html::push_html(&mut out, parser);
    code::frame_code_blocks(&out)
}

/// Replace each fenced/indented code block in a pulldown event stream with
/// server-side syntect-highlighted HTML (via [`code::highlight`]), so a Markdown
/// renderer that opts in emits coloured code with no client highlighter.
/// Non-code events pass through untouched. The fence info string's first token
/// is the language (`rust` from ```` ```rust ````); an indented or bare block
/// highlights as plain text.
///
/// This is the shared highlighting seam: the Catalog material renderer
/// (`portal::workshops::loader`) applies it, so a slide's code reads the same
/// on every deck face. The plain [`render`] path
/// deliberately does not — README/doc prose keeps its inert `language-…` fence
/// classes rather than gaining highlighting it never had.
#[must_use]
pub fn highlight_code_blocks(events: Vec<Event<'_>>) -> Vec<Event<'_>> {
    let mut out = Vec::with_capacity(events.len());
    let mut lang: Option<String> = None;
    let mut code = String::new();
    for event in events {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                lang = Some(match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split([' ', ','])
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                    CodeBlockKind::Indented => String::new(),
                });
                code.clear();
            }
            Event::Text(text) if lang.is_some() => code.push_str(&text),
            Event::End(TagEnd::CodeBlock) if lang.is_some() => {
                let lang = lang.take().unwrap_or_default();
                let html = code::with_code_frame(&code::highlight(&code, &lang));
                out.push(Event::Html(CowStr::from(html)));
                code.clear();
            }
            other => out.push(other),
        }
    }
    out
}

/// Extensions that make a markdown image reference a video rather than a
/// picture.
///
/// MP4 (H.264) is the only accepted format, deliberately. The rendered
/// `<video>` carries a single `src` rather than a list of `<source>`
/// children, so a second format would be an alternative to choose between
/// rather than a fallback — one more way to pick wrong, buying no reach we
/// do not already have. Requiring one format also keeps this list and the
/// asset pipeline's `content_type_for` trivially in step, which the
/// `every_renderable_video_extension_is_uploadable` guard pins: an
/// extension recognized here but not there would upload as nothing and
/// then 404 in every deployment.
///
/// Nothing in the workspace transcodes, so an author converts first.
pub const VIDEO_EXTENSIONS: &[&str] = &["mp4"];

/// True when a markdown image destination names a video file.
#[must_use]
pub fn is_video_src(dest: &str) -> bool {
    // Compare on the path only: a query or fragment must not defeat the
    // extension match, and the comparison is case-insensitive because a
    // camera or screen recorder may hand back `.MP4`.
    let path = dest.split(['?', '#']).next().unwrap_or(dest);
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        VIDEO_EXTENSIONS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// Replace each markdown image whose destination is a video with a
/// `<video>` element, so an author writes one syntax — `![caption](…)` —
/// for every kind of media and the renderer picks the right element.
///
/// Markdown has no video syntax, and the alternative is hand-written HTML
/// in content, which no linter checks and no asset gate follows. Reusing
/// the image syntax keeps a clip inside the seam that already resolves
/// asset URLs and the `assets verify` sweep that already walks `](img/…)`
/// references.
///
/// `<video>` has no `alt`, so the image's alt text becomes the accessible
/// name and the fallback content a browser shows when it cannot play the
/// file. Playback is `controls` and `preload="metadata"` — never autoplay:
/// a slide deck opens many slides at once, and a clip that starts itself
/// is both a bandwidth surprise and an accessibility failure.
#[must_use]
pub fn upgrade_video_images(events: Vec<Event<'_>>) -> Vec<Event<'_>> {
    let mut out = Vec::with_capacity(events.len());
    // `Some(..)` while inside a video image, collecting its alt text; the
    // nested text events are the caption, not page content.
    let mut pending: Option<(String, String)> = None;
    for event in events {
        match event {
            Event::Start(Tag::Image { dest_url, .. }) if is_video_src(&dest_url) => {
                pending = Some((dest_url.to_string(), String::new()));
            }
            Event::Text(text) | Event::Code(text) if pending.is_some() => {
                if let Some((_, alt)) = pending.as_mut() {
                    alt.push_str(&text);
                }
            }
            Event::End(TagEnd::Image) if pending.is_some() => {
                let (src, alt) = pending.take().unwrap_or_default();
                out.push(Event::Html(CowStr::from(video_html(&src, &alt))));
            }
            other => out.push(other),
        }
    }
    out
}

/// The `<video>` element for one resolved source and its caption. Both are
/// escaped: a destination and an alt string are author input, and this is
/// the one place they become raw HTML rather than pulldown-escaped text.
fn video_html(src: &str, alt: &str) -> String {
    let src = escape_attribute(src);
    let alt = escape_attribute(alt);
    format!(
        "<p><video src=\"{src}\" controls preload=\"metadata\" playsinline \
         aria-label=\"{alt}\">{alt}</video></p>"
    )
}

/// Escape the five characters that could break out of a double-quoted HTML
/// attribute or the surrounding element.
fn escape_attribute(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Like [`render`], but every link destination is passed through
/// `rewrite` first and every heading gets a slug `id` so in-page anchors
/// resolve. Used to serve repo-relative Markdown (a README, a doc) on the
/// web: a link written for a git reader (`docs/glossary/project.md`,
/// `templates/x/y.md`) is retargeted onto its site route, and a
/// same-page anchor (`#trademarks`) lands on the matching heading.
#[must_use]
pub fn render_with_link_rewrite(src: &str, rewrite: impl Fn(&str) -> String) -> String {
    render_with_link_filter(src, |dest| Some(rewrite(dest)))
}

/// Render repository Markdown while leaving unavailable links as plain text.
/// A `None` destination removes only the link wrapper; its readable label
/// stays in the page.
#[must_use]
pub fn render_with_link_filter(src: &str, rewrite: impl Fn(&str) -> Option<String>) -> String {
    let events: Vec<Event> = Parser::new_ext(src, markdown_options()).collect();
    let mut out_events: Vec<Event> = Vec::with_capacity(events.len());
    let mut suppressed_links = 0_usize;

    for i in 0..events.len() {
        match &events[i] {
            // Stamp a slug id on headings that don't already declare one.
            Event::Start(Tag::Heading {
                level,
                id: None,
                classes,
                attrs,
            }) => {
                let text = heading_text(&events[i + 1..]);
                out_events.push(Event::Start(Tag::Heading {
                    level: *level,
                    id: Some(slugify(&text).into()),
                    classes: classes.clone(),
                    attrs: attrs.clone(),
                }));
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => match rewrite(dest_url) {
                Some(href) => out_events.push(Event::Start(Tag::Link {
                    link_type: *link_type,
                    dest_url: CowStr::from(href),
                    title: title.clone(),
                    id: id.clone(),
                })),
                None => suppressed_links += 1,
            },
            Event::End(TagEnd::Link) if suppressed_links > 0 => suppressed_links -= 1,
            other => out_events.push(other.clone()),
        }
    }

    let mut out = String::new();
    html::push_html(&mut out, out_events.into_iter());
    code::frame_code_blocks(&out)
}

/// Concatenate the text of a heading from the events following its
/// `Start(Heading)` up to the matching `End`. `Code` spans count as text.
fn heading_text(rest: &[Event]) -> String {
    let mut text = String::new();
    for ev in rest {
        match ev {
            Event::End(TagEnd::Heading(_)) => break,
            Event::Text(t) | Event::Code(t) => text.push_str(t),
            _ => {}
        }
    }
    text
}

/// GitHub-style heading slug: lowercase, drop punctuation, spaces → `-`,
/// keep existing hyphens and underscores.
#[must_use]
fn slugify(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if c == ' ' {
            out.push('-');
        } else if c == '-' || c == '_' {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::render;

    #[test]
    fn renders_heading_and_emphasis() {
        let html = render("# Hello\n\nA *bold* claim.");
        assert!(html.contains("<h1>Hello</h1>"));
        assert!(html.contains("<em>bold</em>"));
    }

    #[test]
    fn highlight_code_blocks_colours_fenced_source_server_side() {
        // The opt-in helper turns a fenced block into syntect-coloured HTML —
        // inline styles in the markup — with no client-side highlighter class.
        use pulldown_cmark::Parser;
        let events: Vec<super::Event> =
            Parser::new("Intro.\n\n```rust\nlet x = 1;\n```\n").collect();
        let mut html = String::new();
        super::html::push_html(&mut html, super::highlight_code_blocks(events).into_iter());
        assert!(html.starts_with("<p>Intro.</p>"), "{html}");
        assert!(
            html.contains("style=\"color:"),
            "server-highlighted spans: {html}"
        );
        assert!(
            !html.contains("class=\"language-rust\""),
            "no hljs class: {html}"
        );
        assert!(
            html.contains("class=\"nav-code\""),
            "highlighted fence is framed: {html}"
        );
        // The workshop renderer runs the HTML pass after highlighting. A fence
        // that is already framed must not gain a second frame.
        let again = super::code::frame_code_blocks(&html);
        assert_eq!(again, html, "framing highlighted HTML is a no-op");
    }

    #[test]
    fn plain_render_frames_each_fenced_block() {
        let html = render(
            "```bash\ncargo test\n```\n\nUse `cargo` inline.\n\n```rust\nfn main() {}\n```\n",
        );
        assert_eq!(
            html.matches("class=\"nav-code\"").count(),
            2,
            "one frame per fence, not per inline code: {html}"
        );
        assert!(
            html.contains("<code>cargo</code>"),
            "inline code stays inline: {html}"
        );
        assert!(
            !html.contains("onclick"),
            "the button has no inline handler: {html}"
        );
    }

    #[test]
    fn plain_render_leaves_fenced_code_unhighlighted() {
        // The default prose path does not highlight — a fenced block keeps its
        // inert `language-…` class and its verbatim text (README/doc commands
        // stay matchable), no syntect spans.
        let html = render("```bash\ncargo run -p hudson -- dev up\n```\n");
        assert!(
            html.contains("cargo run -p hudson -- dev up"),
            "verbatim command: {html}"
        );
        assert!(
            !html.contains("style=\"color:"),
            "no syntect styling: {html}"
        );
    }

    #[test]
    fn renders_bulleted_list() {
        let html = render("- first\n- second\n");
        assert!(html.contains("<ul>"));
        assert!(html.contains("<li>first</li>"));
    }

    #[test]
    fn link_rewrite_retargets_only_relative_links() {
        use super::render_with_link_rewrite;
        let src = "[a](docs/x.md) and [b](https://example.com)";
        let html = render_with_link_rewrite(src, |d| {
            if d.starts_with("http") {
                d.to_string()
            } else {
                format!("/site/{d}")
            }
        });
        assert!(html.contains("href=\"/site/docs/x.md\""), "got: {html}");
        assert!(html.contains("href=\"https://example.com\""), "got: {html}");
    }

    #[test]
    fn link_rewrite_stamps_heading_ids_for_anchors() {
        use super::render_with_link_rewrite;
        // The in-page `#trademarks` anchor only resolves if the heading
        // carries a matching id.
        let html =
            render_with_link_rewrite("### Trademarks\n\n[x](#trademarks)", ToString::to_string);
        assert!(html.contains("id=\"trademarks\""), "got: {html}");
    }

    #[test]
    fn filtered_link_keeps_its_label_without_a_dead_href() {
        use super::render_with_link_filter;
        let html =
            render_with_link_filter("[internal](../docs/x.md) and [public](/notations)", |d| {
                (!d.starts_with("../docs/")).then(|| d.to_string())
            });
        assert!(
            html.contains("internal and <a href=\"/notations\">public</a>"),
            "{html}"
        );
        assert!(!html.contains("../docs/x.md"), "{html}");
    }
    #[test]
    fn video_images_become_escaped_video_elements() {
        use pulldown_cmark::{Event, Parser};
        assert!(super::is_video_src("clips/demo.MP4?autoplay=1#t=2"));
        assert!(!super::is_video_src("img/photo.jpg"));
        assert!(!super::is_video_src("no-extension"));
        let events: Vec<Event<'_>> =
            Parser::new("![A \"quoted\" & it's `clip`](clips/demo.mp4) and ![photo](img/a.jpg)")
                .collect();
        let upgraded = super::upgrade_video_images(events);
        let html: String = upgraded
            .iter()
            .filter_map(|event| match event {
                Event::Html(html) => Some(html.to_string()),
                _ => None,
            })
            .collect();
        assert!(html.contains("src=\"clips/demo.mp4\""), "{html}");
        assert!(
            html.contains("A &quot;quoted&quot; &amp; it&#39;s clip"),
            "{html}"
        );
        assert!(upgraded
            .iter()
            .any(|event| matches!(event, Event::Start(pulldown_cmark::Tag::Image { .. }))));
    }

    #[test]
    fn indented_code_highlights_as_plain_text_and_unsafe_links_are_neutralized() {
        use pulldown_cmark::{Event, Parser};
        let events: Vec<Event<'_>> = Parser::new("    let x = 1;\n").collect();
        let html = format!("{:?}", super::highlight_code_blocks(events));
        assert!(html.contains("nav-code"), "{html}");
        assert!(html.contains("let x = 1;"), "{html}");
        let document =
            super::render_document("[run](javascript:alert(1)) and [mail](mailto:a@example.com)");
        assert!(document.contains("href=\"#\""), "{document}");
        assert!(document.contains("mailto:a@example.com"), "{document}");
    }

    #[test]
    fn a_signing_field_that_names_no_signer_stays_as_written() {
        let document = super::render_document("{{.signature}} then {{client.signature}}");
        assert!(document.contains("{{.signature}} then "), "{document}");
        assert!(document.contains("Client signature"), "{document}");
    }

    #[test]
    fn attribute_text_is_escaped_and_slugs_keep_hyphens_and_underscores() {
        assert_eq!(
            super::escape_attribute("<a & \"b\">'c'"),
            "&lt;a &amp; &quot;b&quot;&gt;&#39;c&#39;"
        );
        assert_eq!(
            super::slugify("How OPA_decides — step-2!"),
            "how-opa_decides--step-2"
        );
    }

    #[test]
    fn indented_code_is_framed_and_a_heading_reads_past_its_emphasis() {
        use pulldown_cmark::{html, Event, Parser};
        let events = super::highlight_code_blocks(Parser::new("    let x = 1;\n").collect());
        let mut out = String::new();
        html::push_html(&mut out, events.into_iter());
        assert!(out.contains("<pre") && out.contains("let x = 1;"), "{out}");

        let heading: Vec<Event> = Parser::new("# The *whole* `title`\n").collect();
        assert_eq!(super::heading_text(&heading[1..]), "The whole title");
    }
}
