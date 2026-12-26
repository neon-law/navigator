//! A priced stage graph: the stages of a matter as a directed acyclic graph.
//!
//! A matter does not run down one line. An agreed divorce can turn contested,
//! a contested case can settle at mediation or go to trial, and every path ends
//! at a judgment. Each node names a stage and its price; each edge says which
//! stage can follow which. Stage links open the stage's pricing card beside the
//! graph.
//!
//! Layout is computed here, server-side, so the SVG needs no script: a node's
//! row is the length of the longest path that reaches it, and a row's nodes keep
//! the catalog's order. An edge between adjacent rows is a curve; an edge that
//! skips a row runs down the nearer side margin so it never crosses a node. A
//! tree with a row too wide to read is drawn as one stacked column per branch.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// One stage in the graph.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct StageNode {
    pub id: String,
    pub title: String,
    pub price: Option<String>,
    pub cadence: Option<String>,
    /// The ids of the stages this one can follow.
    pub after: Vec<String>,
}

const NODE_W: f64 = 256.0;
const NODE_H: f64 = 64.0;
const GAP_X: f64 = 24.0;
const GAP_Y: f64 = 56.0;
const MARGIN: f64 = 48.0;
const PAD: f64 = 16.0;
/// The widest row the graph draws side by side. A tree with a wider row stacks
/// each branch in its own column instead, so its text stays readable.
const MAX_ROW: usize = 5;
/// The gap between stacked stages, and how far each deeper one is indented.
const STACK_GAP: f64 = 16.0;
const INDENT: f64 = 24.0;
/// The longest title one line of a node holds.
const LINE: usize = 31;

/// Break an unpriced title that is too long for one line at the last space that fits.
fn title_lines(title: &str) -> (&str, Option<&str>) {
    if title.chars().count() <= LINE {
        return (title, None);
    }
    let space = title
        .char_indices()
        .take(LINE + 1)
        .filter(|(_, c)| *c == ' ')
        .last();
    match space {
        Some((at, _)) => (&title[..at], Some(&title[at + 1..])),
        None => (title, None),
    }
}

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

/// The one stage each stage follows, when the stages form a single tree with a
/// row too wide to draw side by side. `None` keeps the row layout.
fn wide_tree(nodes: &[StageNode], rank: &[usize]) -> Option<Vec<Option<usize>>> {
    let widest = rank
        .iter()
        .map(|r| rank.iter().filter(|x| *x == r).count())
        .max()?;
    let roots = nodes.iter().filter(|node| node.after.is_empty()).count();
    if widest <= MAX_ROW || roots != 1 {
        return None;
    }
    nodes
        .iter()
        .map(|node| match node.after.as_slice() {
            [] => Some(None),
            [parent] => nodes.iter().position(|n| &n.id == parent).map(Some),
            _ => None,
        })
        .collect()
}

/// Lay a wide tree out as columns: the root on top, its branches in a row, and
/// every later stage stacked under the stage it follows.
#[allow(clippy::cast_precision_loss)]
fn column_layout(parents: &[Option<usize>]) -> (f64, f64, Vec<(f64, f64)>) {
    let children = |of: usize| {
        (0..parents.len())
            .rev()
            .filter(move |&i| parents[i] == Some(of))
            .collect::<Vec<_>>()
    };
    let mut positions = vec![(0.0, PAD); parents.len()];
    let root = parents.iter().position(Option::is_none).unwrap_or(0);
    let mut branches = children(root);
    branches.reverse();
    let column_w = NODE_W + INDENT + GAP_X;
    let width = 2.0 * PAD + branches.len() as f64 * column_w - GAP_X;
    positions[root].0 = (width - NODE_W) / 2.0;
    let mut bottom = PAD + NODE_H;
    for (column, &branch) in branches.iter().enumerate() {
        let mut y = PAD + NODE_H + GAP_Y;
        let mut stack = vec![(branch, 0usize)];
        while let Some((stage, depth)) = stack.pop() {
            let x = PAD + column as f64 * column_w + depth as f64 * INDENT;
            positions[stage] = (x, y);
            bottom = bottom.max(y + NODE_H);
            y += NODE_H + STACK_GAP;
            stack.extend(children(stage).into_iter().map(|child| (child, depth + 1)));
        }
    }
    (width, bottom + PAD, positions)
}

/// The path from a stage to one stacked beneath it: down its left edge, then
/// across to the child.
fn stacked_path(from: (f64, f64), to: (f64, f64)) -> String {
    let rail = from.0 + INDENT / 2.0;
    let (start, end) = (from.1 + NODE_H, to.1 + NODE_H / 2.0);
    format!("M{rail},{start} V{end} H{}", to.0)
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
    let (mut width, mut height, mut positions, rank) = layout(&nodes);
    let marker = format!("{id_prefix}-arrow");
    let outgoing = if let Some(parents) = wide_tree(&nodes, &rank) {
        (width, height, positions) = column_layout(&parents);
        let mut paths = vec![Vec::new(); nodes.len()];
        for (child, parent) in parents.iter().enumerate() {
            if let Some(parent) = *parent {
                let (from, to) = (positions[parent], positions[child]);
                paths[parent].push(if rank[parent] == 0 {
                    edge_path(from, to, None, width)
                } else {
                    stacked_path(from, to)
                });
            }
        }
        paths
    } else {
        outgoing_edges(&nodes, &rank, &positions, width)
    };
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
                        a {
                            class: "stage-graph__link",
                            href: "#{id_prefix}-{node.id}",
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
                            } else if let (first, Some(second)) = title_lines(&node.title) {
                                text { x: "{x + 14.0}", y: "{y + 28.0}", class: "stage-graph__title", "{first}" }
                                text { x: "{x + 14.0}", y: "{y + 48.0}", class: "stage-graph__title", "{second}" }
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
        }
    }

    #[test]
    fn a_long_title_breaks_at_a_space_onto_a_second_line() {
        assert_eq!(title_lines("Example County"), ("Example County", None));
        assert_eq!(
            title_lines("Superior Court of Example, County of Example"),
            ("Superior Court of Example,", Some("County of Example"))
        );
        let accented = "é".repeat(LINE + 9);
        assert_eq!(title_lines(&accented), (accented.as_str(), None));
        let unbroken = "x".repeat(LINE + 9);
        assert_eq!(title_lines(&unbroken), (unbroken.as_str(), None));
    }

    #[test]
    fn a_wide_tree_stacks_each_branch_in_its_own_column() {
        let mut nodes = vec![
            node("start", &[]),
            node("a", &["start"]),
            node("b", &["start"]),
        ];
        for id in ["a1", "a2", "a3"] {
            nodes.push(node(id, &["a"]));
        }
        for id in ["b1", "b2", "b3"] {
            nodes.push(node(id, &["b"]));
        }
        let parents = wide_tree(&nodes, &ranks(&nodes)).expect("six leaves are too wide");
        let (width, height, at) = column_layout(&parents);
        let same = |a: f64, b: f64| (a - b).abs() < 0.01;
        assert!(same(at[1].1, at[2].1), "branches share a row");
        assert!(
            same(at[3].0, at[4].0) && same(at[4].0, at[5].0),
            "leaves share a column"
        );
        assert!(at[3].1 < at[4].1 && at[4].1 < at[5].1, "in catalog order");
        for (i, a) in at.iter().enumerate() {
            assert!(a.0 >= 0.0 && a.0 + NODE_W <= width && a.1 + NODE_H <= height);
            for b in &at[i + 1..] {
                assert!(
                    (a.0 - b.0).abs() >= NODE_W || (a.1 - b.1).abs() >= NODE_H,
                    "stages overlap: {a:?} {b:?}"
                );
            }
        }
        nodes.push(node("both", &["a", "b"]));
        assert!(
            wide_tree(&nodes, &ranks(&nodes)).is_none(),
            "a stage that follows two others keeps the row layout"
        );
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
}
