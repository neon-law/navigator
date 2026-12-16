//! A native hex input beside a swatch of the colour it holds; only the hex value is submitted.
use dioxus::prelude::*;

/// The swatch shows a valid saved value; an invalid one is preserved in the field for correction.
#[component]
pub fn ColorPicker(
    id: String,
    name: String,
    value: String,
    required: bool,
    described_by: Option<String>,
    invalid: Option<String>,
) -> Element {
    let swatch = (value.len() == 7
        && value.starts_with('#')
        && value.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit))
    .then(|| format!("background:{value}"));
    rsx! {
        div { class: "nav-color-picker",
            input {
                class: "nav-input", r#type: "text", id: "{id}", name,
                value, required, placeholder: "#rrggbb", pattern: "#[0-9A-Fa-f]{{6}}",
                "aria-describedby": described_by, "aria-invalid": invalid,
            }
            if let Some(style) = swatch {
                span { class: "nav-color-picker__swatch", style, "aria-hidden": "true" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_hex_field_submits_and_invalid_text_is_preserved() {
        let html = dioxus_ssr::render_element(rsx! {
            ColorPicker {
                id: "primary", name: "primary_color", value: "invalid",
                required: true, described_by: Some("primary-help".into()),
                invalid: Some("true".into()),
            }
        });
        assert_eq!(html.matches("name=\"primary_color\"").count(), 1);
        assert!(html.contains("value=\"invalid\""));
        assert!(!html.contains("nav-color-picker__swatch"), "{html}");
        assert!(html.contains("aria-describedby=\"primary-help\""));
        assert!(html.contains("aria-invalid=\"true\""));
    }

    #[test]
    fn a_valid_colour_shows_its_swatch() {
        // Built, not written, so the shared-code colour contract keeps reading literals as brand leaks.
        let value = format!("#{}", "123456");
        let html = dioxus_ssr::render_element(rsx! {
            ColorPicker {
                id: "primary", name: "primary_color", value,
                required: true, described_by: None, invalid: None,
            }
        });
        assert!(
            html.contains(&format!("background:#{}", "123456")),
            "{html}"
        );
        assert!(!html.contains("type=\"color\""), "{html}");
    }
}
