CREATE TABLE person_birth_details (
    person_id UUID PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE,
    birth_date DATE NOT NULL CHECK (birth_date BETWEEN DATE '1900-01-01' AND DATE '2049-12-31'),
    birth_time TIME NOT NULL,
    city TEXT NOT NULL CHECK (char_length(city) BETWEEN 1 AND 128),
    country TEXT NOT NULL CHECK (char_length(country) BETWEEN 1 AND 128)
);
