//! A priced stage graph: the stages of a matter as a directed acyclic graph.
//!
//! A matter does not run down one line. An agreed divorce can turn contested,
//! a contested case can settle at mediation or go to trial, and every path ends
//! at a judgment. Each node names a stage and its price; each edge says which
//! stage can follow which. Stage links open the corresponding pricing details
//! in the list below.
//!
//! Layout is computed here, server-side, so the SVG needs no script: a node's
//! row is the length of the longest path that reaches it, and a row's nodes keep
//! the catalog's order. An edge between adjacent rows is a curve; an edge that
//! skips a row runs down the nearer side margin so it never crosses a node.

use dioxus::prelude::*;

/// One stage in the graph.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct StageNode {
    pub id: String,
    pub title: String,
    pub price: Option<String>,
    pub cadence: Option<String>,
    /// The ids of the stages this one can follow.
    pub after: Vec<String>,
    /// Short lines the stage's hover panel names: what the fee covers, what
    /// it leaves out, which hearings come after. Authored pre-wrapped.
    pub details: Vec<String>,
}

const NODE_W: f64 = 256.0;
const NODE_H: f64 = 64.0;
const GAP_X: f64 = 24.0;
const GAP_Y: f64 = 56.0;
const MARGIN: f64 = 48.0;
const PAD: f64 = 16.0;

/// The hover detail panel's geometry, derived from authored line counts
/// rather than font metrics: an approximate glyph advance at the panel's
/// 12px font size, the padding around the text, and one line's height.
const DETAIL_CHAR_W: f64 = 6.6;
const DETAIL_PAD: f64 = 12.0;
const DETAIL_LINE_H: f64 = 18.0;

/// Each node's row: 0 for a stage that follows nothing, otherwise one more
/// than the deepest stage it follows. An unknown id, or a cycle, is ignored
/// rather than looping forever.
fn ranks(nodes: &[StageNode]) -> Vec<usize> {
    let mut rank = vec![0usize; nodes.len()];
    for _ in 0..nodes.len() {
        let mut changed = false;
        for (i, node) in nodes.iter().enumerate() {
            let deepest = node
                .after
                .iter()
                .filter_map(|id| nodes.iter().position(|n| &n.id == id))
                .map(|p| rank[p] + 1)
                .max()
                .unwrap_or(0);
            if deepest > rank[i] && deepest < nodes.len() {
                rank[i] = deepest;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    rank
}

#[allow(clippy::cast_precision_loss)]
fn layout(nodes: &[StageNode]) -> (f64, f64, Vec<(f64, f64)>, Vec<usize>) {
    let rank = ranks(nodes);
    let rows = rank.iter().max().map_or(0, |r| r + 1);
    let per_row = |r: usize| rank.iter().filter(|&&x| x == r).count();
    let cols = (0..rows).map(per_row).max().unwrap_or(0) as f64;
    let width = 2.0 * MARGIN + cols * NODE_W + (cols - 1.0).max(0.0) * GAP_X;
    let height = 2.0 * PAD + rows as f64 * NODE_H + (rows as f64 - 1.0).max(0.0) * GAP_Y;
    let mut seen = vec![0usize; rows];
    let positions = rank
        .iter()
        .map(|&r| {
            let k = per_row(r) as f64;
            let row_w = k * NODE_W + (k - 1.0) * GAP_X;
            let x = (width - row_w) / 2.0 + seen[r] as f64 * (NODE_W + GAP_X);
            seen[r] += 1;
            (x, PAD + r as f64 * (NODE_H + GAP_Y))
        })
        .collect();
    (width, height, positions, rank)
}

/// Which margin a skipping edge from a stage at `x` runs down: the nearer one,
/// or for a centred stage the one `centred_left` names.
fn runs_left(x: f64, width: f64, centred_left: bool) -> bool {
    let centre = x + NODE_W / 2.0;
    if (centre - width / 2.0).abs() < 1.0 {
        centred_left
    } else {
        centre < width / 2.0
    }
}

/// A stage's hover detail panel as `(x, y, width, height)`, or `None` when
/// the stage carries no details. Centred on the node, above it when there is
/// room and below it when there is not, and clamped inside the graph's
/// layout box so the panel never widens the scrollable area from inside.
#[allow(clippy::cast_precision_loss)]
fn detail_panel(
    node: &StageNode,
    (x, y): (f64, f64),
    (width, height): (f64, f64),
) -> Option<(f64, f64, f64, f64)> {
    if node.details.is_empty() {
        return None;
    }
    let longest = node.details.iter().map(String::len).max()? as f64;
    let panel_w = (longest * DETAIL_CHAR_W + 2.0 * DETAIL_PAD).min(width);
    let panel_h = 2.0 * DETAIL_PAD + node.details.len() as f64 * DETAIL_LINE_H;
    let panel_x = (x + NODE_W / 2.0 - panel_w / 2.0).clamp(0.0, (width - panel_w).max(0.0));
    let above = y - GAP_Y / 4.0 - panel_h;
    let panel_y = if above >= 0.0 {
        above
    } else {
        (y + NODE_H + GAP_Y / 4.0).clamp(0.0, (height - panel_h).max(0.0))
    };
    Some((panel_x, panel_y, panel_w, panel_h))
}

/// The SVG path for the edge from `from` to `to`. A skipping edge runs down
/// the side margin in its own `lane`, outward from the nodes, so two of them
/// never share a line. Lane 0 is innermost.
#[allow(clippy::cast_precision_loss)]
fn edge_path(from: (f64, f64), to: (f64, f64), skip: Option<(bool, usize)>, width: f64) -> String {
    let (fx, fy) = from;
    let (tx, ty) = to;
    let Some((left, lane)) = skip else {
        let (sx, sy) = (fx + NODE_W / 2.0, fy + NODE_H);
        let (ex, ey) = (tx + NODE_W / 2.0, ty);
        let mid = GAP_Y / 2.0;
        return format!("M{sx},{sy} C{sx},{} {ex},{} {ex},{ey}", sy + mid, ey - mid);
    };
    let inset = MARGIN - 16.0 - lane as f64 * 12.0;
    let side = if left { inset } else { width - inset };
    let start = if left { fx } else { fx + NODE_W };
    let end = if left { tx } else { tx + NODE_W };
    let (sy, ey) = (fy + NODE_H / 2.0, ty + NODE_H / 2.0);
    if runs_left(tx, width, left) != left {
        // Approach an opposite-side stage through the gap above its row.
        // A direct horizontal run would pass behind the stage beside it.
        let above_row = ty - GAP_Y / 4.0;
        let beside_stage = end + if left { -GAP_X / 2.0 } else { GAP_X / 2.0 };
        return format!("M{start},{sy} H{side} V{above_row} H{beside_stage} V{ey} H{end}");
    }
    format!("M{start},{sy} H{side} V{ey} H{end}")
}

/// Every edge's SVG path. An edge that skips a row runs down a side margin;
/// on each side the shorter skips take the inner lanes, so a longer one runs
/// outside them and no two cross.
fn outgoing_edges(
    nodes: &[StageNode],
    rank: &[usize],
    positions: &[(f64, f64)],
    width: f64,
) -> Vec<Vec<String>> {
    let (mut lefts, mut rights) = (0usize, 0usize);
    let mut links = Vec::new();
    for (child, node) in nodes.iter().enumerate() {
        for parent in node
            .after
            .iter()
            .filter_map(|id| nodes.iter().position(|n| &n.id == id))
        {
            let side = (rank[child] > rank[parent] + 1).then(|| {
                let left = runs_left(positions[parent].0, width, lefts <= rights);
                *if left { &mut lefts } else { &mut rights } += 1;
                left
            });
            links.push((parent, child, side));
        }
    }
    let span = |(parent, child): (usize, usize)| rank[child] - rank[parent];
    let mut paths = vec![Vec::new(); nodes.len()];
    for (i, &(parent, child, side)) in links.iter().enumerate() {
        let skip = side.map(|left| {
            let mine = (span((parent, child)), i);
            let lane = links
                .iter()
                .enumerate()
                .filter(|(j, (p, c, s))| *s == Some(left) && (span((*p, *c)), *j) < mine)
                .count();
            (left, lane)
        });
        paths[parent].push(edge_path(positions[parent], positions[child], skip, width));
    }
    paths
}

/// The stage graph. `id_prefix` keeps the arrowhead marker's id unique when a
/// page carries more than one graph.
#[component]
pub(crate) fn StageGraph(nodes: Vec<StageNode>, id_prefix: String) -> Element {
    let (width, height, positions, rank) = layout(&nodes);
    let marker = format!("{id_prefix}-arrow");
    let outgoing = outgoing_edges(&nodes, &rank, &positions, width);
    rsx! {
        div { class: "stage-graph",
            svg {
                xmlns: "http://www.w3.org/2000/svg",
                "viewBox": "0 0 {width} {height}",
                width: "{width}",
                height: "{height}",
                class: "stage-graph__svg",
                defs {
                    marker {
                        id: "{marker}",
                        "viewBox": "0 0 10 10",
                        "refX": "9",
                        "refY": "5",
                        "markerWidth": "7",
                        "markerHeight": "7",
                        orient: "auto-start-reverse",
                        path { d: "M0,0 L10,5 L0,10 z", class: "stage-graph__arrow" }
                    }
                }
                for ((node, (x, y)), paths) in nodes.iter().zip(&positions).zip(&outgoing) {
                    g { class: "stage-graph__stage",
                        for d in paths {
                            path { d: "{d}", class: "stage-graph__edge", "marker-end": "url(#{marker})", "aria-hidden": "true" }
                        }
                        if let Some((px, py, pw, ph)) = detail_panel(node, (*x, *y), (width, height)) {
                            g { class: "stage-graph__detail",
                                rect {
                                    x: "{px}",
                                    y: "{py}",
                                    width: "{pw}",
                                    height: "{ph}",
                                    rx: "8",
                                    class: "stage-graph__detail-box",
                                }
                                for (line, index) in node.details.iter().zip(0..) {
                                    text {
                                        x: "{px + DETAIL_PAD}",
                                        y: "{py + DETAIL_PAD + DETAIL_LINE_H * (index as f64) + 9.0}",
                                        class: "stage-graph__detail-line",
                                        "{line}"
                                    }
                                }
                            }
                        }
                        a { class: "stage-graph__link", href: "#{id_prefix}-{node.id}",
                            rect {
                                x: "{x}",
                                y: "{y}",
                                width: "{NODE_W}",
                                height: "{NODE_H}",
                                rx: "12",
                                class: "stage-graph__node",
                            }
                            if let Some(price) = node.price.as_ref() {
                                text { x: "{x + 14.0}", y: "{y + 26.0}", class: "stage-graph__title", "{node.title}" }
                                text { x: "{x + 14.0}", y: "{y + 50.0}", class: "stage-graph__price",
                                    "{price}"
                                    if let Some(cadence) = node.cadence.as_ref() {
                                        tspan { class: "stage-graph__cadence", " {cadence}" }
                                    }
                                }
                            } else {
                                text { x: "{x + 14.0}", y: "{y + 38.0}", class: "stage-graph__title", "{node.title}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, after: &[&str]) -> StageNode {
        StageNode {
            id: id.to_string(),
            title: id.to_string(),
            price: Some("$1".to_string()),
            cadence: None,
            after: after.iter().map(ToString::to_string).collect(),
            details: Vec::new(),
        }
    }

    #[test]
    fn a_stage_sits_one_row_below_the_deepest_stage_it_follows() {
        let nodes = vec![
            node("agree", &[]),
            node("contested", &["agree"]),
            node("mediation", &["contested"]),
            node("judgment", &["agree", "contested", "mediation"]),
        ];
        assert_eq!(ranks(&nodes), vec![0, 1, 2, 3]);
    }

    #[test]
    fn a_cycle_or_unknown_id_does_not_hang_the_layout() {
        let nodes = vec![
            node("a", &["b"]),
            node("b", &["a"]),
            node("c", &["missing"]),
        ];
        let rank = ranks(&nodes);
        assert!(rank.iter().all(|&r| r < nodes.len()), "{rank:?}");
        assert_eq!(rank[2], 0);
    }

    #[test]
    fn a_skipping_edge_approaches_an_opposite_side_stage_above_its_neighbor() {
        let from = (MARGIN + NODE_W + GAP_X, PAD);
        let to = (MARGIN, PAD + 2.0 * (NODE_H + GAP_Y));
        let width = 2.0 * MARGIN + 2.0 * NODE_W + GAP_X;
        let edge = edge_path(from, to, Some((false, 0)), width);

        let above_row = to.1 - GAP_Y / 4.0;
        let between_stages = to.0 + NODE_W + GAP_X / 2.0;
        assert!(
            edge.contains(&format!("V{above_row} H{between_stages}")),
            "{edge}"
        );
    }

    #[test]
    fn edges_that_skip_a_row_run_down_the_margin_in_separate_lanes() {
        let nodes = vec![
            node("agree", &[]),
            node("contested", &[]),
            node("trial", &["contested"]),
            node("judgment", &["agree", "trial"]),
        ];
        let (width, _, positions, rank) = layout(&nodes);
        assert_eq!(rank, vec![0, 0, 1, 2]);
        let first = edge_path(positions[0], positions[3], Some((true, 0)), width);
        let second = edge_path(positions[2], positions[3], Some((true, 1)), width);
        assert!(first.contains(&format!("H{}", MARGIN - 16.0)), "{first}");
        assert!(second.contains(&format!("H{}", MARGIN - 28.0)), "{second}");
    }

    fn detailed_node(id: &str, after: &[&str], details: &[&str]) -> StageNode {
        let mut node = node(id, after);
        node.details = details.iter().map(ToString::to_string).collect();
        node
    }

    #[test]
    fn a_stage_without_details_draws_no_detail_panel() {
        let nodes = vec![node("agree", &[])];
        let (width, height, positions, _) = layout(&nodes);
        assert!(detail_panel(&nodes[0], positions[0], (width, height)).is_none());
    }

    #[test]
    fn a_detail_panel_sits_above_its_stage_and_inside_the_graph_box() {
        let nodes = vec![
            node("agree", &[]),
            detailed_node(
                "judgment",
                &["agree"],
                &[
                    "Covers the agreement and the papers.",
                    "Five remote hearings included.",
                ],
            ),
        ];
        let (width, height, positions, _) = layout(&nodes);
        let (px, py, pw, ph) =
            detail_panel(&nodes[1], positions[1], (width, height)).expect("panel");
        assert!(
            py + ph <= positions[1].1,
            "panel clears the node vertically"
        );
        assert!(
            px >= 0.0 && px + pw <= width,
            "panel inside the box horizontally"
        );
        assert!(ph > 2.0 * DETAIL_PAD, "panel height grows with its lines");
    }

    #[test]
    fn a_top_row_stage_lacks_room_above_so_its_panel_drops_below() {
        let nodes = vec![detailed_node("agree", &[], &["One line."])];
        let (width, height, positions, _) = layout(&nodes);
        let (_, py, _, _) = detail_panel(&nodes[0], positions[0], (width, height)).expect("panel");
        assert!(py > positions[0].1, "panel below the node: {py}");
        assert!(py <= height, "panel inside the box vertically");
    }

    #[test]
    fn a_detail_panel_never_widens_the_scrollable_area() {
        let nodes = vec![
            node("agree", &[]),
            detailed_node(
                "contested",
                &["agree"],
                &["The flat fee covers the case through the final judgment."],
            ),
        ];
        let (width, height, positions, _) = layout(&nodes);
        let (px, _, pw, _) = detail_panel(&nodes[1], positions[1], (width, height)).expect("panel");
        assert!(
            px >= 0.0 && px + pw <= width,
            "panel clamped into {width}: {px}..{}",
            px + pw
        );
    }
}
