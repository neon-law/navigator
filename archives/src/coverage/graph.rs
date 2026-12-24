//! Portable rows from the AGE projection in the archive's source transaction.

use super::{Relation, RelationKind};

#[derive(Clone, Copy)]
pub(super) enum Projection {
    Vertex,
    Edge,
}

impl Projection {
    pub(super) fn for_relation(relation: &Relation) -> Option<Self> {
        if relation.kind != RelationKind::Derived || relation.schema != "navigator_graph" {
            return None;
        }
        match relation.name.as_str() {
            "graph_vertex" => Some(Self::Vertex),
            "graph_edge" => Some(Self::Edge),
            _ => None,
        }
    }

    pub(super) fn columns(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Vertex => &[
                ("label", "text"),
                ("source_key", "text"),
                ("graphid", "text"),
                ("properties", "jsonb"),
            ],
            Self::Edge => &[
                ("label", "text"),
                ("start_label", "text"),
                ("start_key", "text"),
                ("end_label", "text"),
                ("end_key", "text"),
                ("graphid", "text"),
                ("properties", "jsonb"),
            ],
        }
    }

    pub(super) fn sql(self) -> &'static str {
        // Read through the base tables so new AGE labels are included with their
        // rows. The inherited table OID names the label in this generation.
        // Left joins retain malformed rows so the required Parquet fields can
        // refuse a generation with a missing label, key, or endpoint.
        match self {
            Self::Vertex => {
                "SELECT label.name::text AS label,
                        (v.properties::text::jsonb->>'id')::uuid::text AS source_key,
                        v.id::text AS graphid, v.properties::text::jsonb::text AS properties
                 FROM navigator_graph._ag_label_vertex v
                 LEFT JOIN ag_catalog.ag_label label ON label.relation = v.tableoid"
            }
            Self::Edge => {
                "SELECT label.name::text AS label,
                        start_label.name::text AS start_label,
                        (start_vertex.properties::text::jsonb->>'id')::uuid::text AS start_key,
                        end_label.name::text AS end_label,
                        (end_vertex.properties::text::jsonb->>'id')::uuid::text AS end_key,
                        e.id::text AS graphid, e.properties::text::jsonb::text AS properties
                 FROM navigator_graph._ag_label_edge e
                 LEFT JOIN ag_catalog.ag_label label ON label.relation = e.tableoid
                 LEFT JOIN navigator_graph._ag_label_vertex start_vertex
                     ON start_vertex.id OPERATOR(ag_catalog.=) e.start_id
                 LEFT JOIN ag_catalog.ag_label start_label ON start_label.relation = start_vertex.tableoid
                 LEFT JOIN navigator_graph._ag_label_vertex end_vertex
                     ON end_vertex.id OPERATOR(ag_catalog.=) e.end_id
                 LEFT JOIN ag_catalog.ag_label end_label ON end_label.relation = end_vertex.tableoid"
            }
        }
    }
}
