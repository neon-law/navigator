//! Shared labels for the validated finite ephemeris body inventory.

use ephemeris::lines::{LineBody, CHART_BODIES};

pub(crate) fn line_body_named(name: &str) -> Option<LineBody> {
    CHART_BODIES
        .iter()
        .copied()
        .find(|body| body.name() == name)
}

pub(crate) fn body_symbol(body: LineBody) -> &'static str {
    match body {
        LineBody::Sun => "☉",
        LineBody::Moon => "☽",
        LineBody::Mercury => "☿",
        LineBody::Venus => "♀",
        LineBody::Mars => "♂",
        LineBody::Jupiter => "♃",
        LineBody::Saturn => "♄",
        LineBody::Uranus => "♅",
        LineBody::Neptune => "♆",
        LineBody::Pluto => "♇",
        LineBody::Chiron => "⚷",
        LineBody::MeanNode | LineBody::TrueNode => "☊",
        LineBody::MeanSouthNode | LineBody::TrueSouthNode => "☋",
        LineBody::MeanLilith => "⚸",
    }
}

pub(crate) fn body_display_name(body: LineBody) -> &'static str {
    match body {
        LineBody::Sun => "Sun",
        LineBody::Moon => "Moon",
        LineBody::Mercury => "Mercury",
        LineBody::Venus => "Venus",
        LineBody::Mars => "Mars",
        LineBody::Jupiter => "Jupiter",
        LineBody::Saturn => "Saturn",
        LineBody::Uranus => "Uranus",
        LineBody::Neptune => "Neptune",
        LineBody::Pluto => "Pluto",
        LineBody::Chiron => "Chiron",
        LineBody::MeanNode | LineBody::TrueNode => "North Node",
        LineBody::MeanSouthNode | LineBody::TrueSouthNode => "South Node",
        LineBody::MeanLilith => "Lilith",
    }
}

/// A chart row's label, naming which node convention each lunar node uses.
pub(crate) fn chart_body_label(body: LineBody) -> &'static str {
    match body {
        LineBody::MeanNode => "Mean North Node",
        LineBody::TrueNode => "True North Node",
        LineBody::MeanSouthNode => "Mean South Node",
        LineBody::TrueSouthNode => "True South Node",
        LineBody::MeanLilith => "Lilith (mean apogee)",
        _ => body_display_name(body),
    }
}

#[cfg(test)]
mod tests {
    use super::{body_display_name, body_symbol};
    use ephemeris::lines::LineBody;

    /// Both conventions of a node wear one name, and the south node and Lilith wear their own.
    #[test]
    fn the_lunar_points_are_named_apart_from_the_north_node() {
        for (body, symbol, name) in [
            (LineBody::MeanNode, "☊", "North Node"),
            (LineBody::MeanSouthNode, "☋", "South Node"),
            (LineBody::TrueSouthNode, "☋", "South Node"),
            (LineBody::MeanLilith, "⚸", "Lilith"),
        ] {
            assert_eq!((body_symbol(body), body_display_name(body)), (symbol, name));
        }
    }
}
