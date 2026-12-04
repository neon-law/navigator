-- The Matters page's Starred view (prototype, Waleed's redesign). A star is one person's bookmark on a matter: it is
-- theirs alone, and starring or unstarring changes nothing for anyone else.
CREATE TABLE project_stars (
    person_id UUID NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    starred_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (person_id, project_id)
);
