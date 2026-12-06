//! The compiled logical archive projection for Navigator's stored relations.

/// A reviewed row set. Each logical archive still carries the relation's schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveRows {
    All,
    ChatSchemaOnly,
    StandaloneAssistantTurns,
}

impl ArchiveRows {
    /// Select the archive rows for an exact Navigator schema and relation.
    #[must_use]
    pub fn navigator(schema: &str, relation: &str) -> Self {
        match (schema, relation) {
            ("public", "assistant_chat") => Self::ChatSchemaOnly,
            ("public", "assistant_turn") => Self::StandaloneAssistantTurns,
            _ => Self::All,
        }
    }

    /// A fixed SQL suffix for the catalog-qualified relation.
    #[must_use]
    pub const fn predicate(self) -> &'static str {
        match self {
            Self::All => "",
            Self::ChatSchemaOnly => " WHERE FALSE",
            Self::StandaloneAssistantTurns => " WHERE assistant_chat_id IS NULL",
        }
    }
}
