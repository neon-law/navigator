//! RFC 9497 verifiable private-term matching shared by the CLI and portal.

use std::collections::HashSet;

use anyhow::{ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use rand_core_06::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use voprf::{
    BlindedElement, EvaluationElement, Group, Proof, Ristretto255, VoprfClient, VoprfServer,
};

/// Produce a fixed-size local candidate with the literal scanner's case folding.
/// Only blinded candidates and keyed evaluations cross the API.
pub fn fingerprint(value: &str) -> Result<[u8; 32]> {
    Ok(Sha256::digest(fold(value)?.as_bytes()).into())
}

fn fold(value: &str) -> Result<String> {
    use regex_syntax::hir::{ClassUnicode, ClassUnicodeRange};
    if value.is_ascii() {
        return Ok(value.to_ascii_lowercase());
    }
    value
        .chars()
        .map(|character| {
            if character.is_ascii() {
                return Ok(character.to_ascii_lowercase());
            }
            let mut class = ClassUnicode::new([ClassUnicodeRange::new(character, character)]);
            class.try_case_fold_simple()?;
            Ok(class
                .ranges()
                .first()
                .map_or(character, ClassUnicodeRange::start)
                .to_ascii_lowercase())
        })
        .collect()
}

/// Maximum blinded candidates in a single request.
pub const BATCH_SIZE: usize = 8192;

/// Maximum candidates per check and per person in one server budget window.
pub const MAX_CHECK_CANDIDATES: usize = 16 * BATCH_SIZE;

/// A batch of blinded candidates and an optional explicit Project selection.
/// An empty selection requests every Project in the caller's scope.
#[derive(Deserialize, Serialize)]
pub struct Request {
    pub projects: Vec<String>,
    pub candidates: Vec<String>,
}

/// The evaluated candidates, proof, and private term outputs under one key.
#[derive(Deserialize, Serialize)]
pub struct Response {
    pub public_key: String,
    pub proof: String,
    pub evaluations: Vec<String>,
    pub term_outputs: Vec<String>,
    pub unresolved_projects: usize,
}

/// Client state. Candidate text and blinding scalars stay in this process.
pub struct Batch<'a> {
    candidates: &'a [[u8; 32]],
    clients: Vec<VoprfClient<Ristretto255>>,
}

impl<'a> Batch<'a> {
    /// Blind a batch using a fresh random scalar for each candidate.
    pub fn blind(candidates: &'a [[u8; 32]], projects: Vec<String>) -> Result<(Self, Request)> {
        ensure!(
            (1..=BATCH_SIZE).contains(&candidates.len()),
            "invalid screening batch size"
        );
        let mut clients = Vec::with_capacity(candidates.len());
        let mut blinded = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            let result = VoprfClient::blind(candidate, &mut OsRng)?;
            clients.push(result.state);
            blinded.push(STANDARD.encode(result.message.serialize()));
        }
        Ok((
            Self {
                candidates,
                clients,
            },
            Request {
                projects,
                candidates: blinded,
            },
        ))
    }

    /// Verify the batch proof and return matching candidate indexes.
    pub fn matches(self, response: &Response) -> Result<Vec<usize>> {
        ensure!(
            response.evaluations.len() == self.clients.len(),
            "incomplete screening evaluation"
        );
        let public_key = Ristretto255::deserialize_elem(&decode::<32>(&response.public_key)?)?;
        let proof = Proof::deserialize(&decode::<64>(&response.proof)?)?;
        let evaluations = response
            .evaluations
            .iter()
            .map(|value| Ok(EvaluationElement::deserialize(&decode::<32>(value)?)?))
            .collect::<Result<Vec<_>>>()?;
        let terms = response
            .term_outputs
            .iter()
            .map(|value| decode::<64>(value))
            .collect::<Result<HashSet<_>>>()?;
        let inputs: Vec<_> = self.candidates.iter().collect();
        let outputs =
            VoprfClient::batch_finalize(&inputs, &self.clients, &evaluations, &proof, public_key)?;
        let mut matches = Vec::new();
        for (index, output) in outputs.enumerate() {
            let value: [u8; 64] = output?.into();
            if terms.contains(&value) {
                matches.push(index);
            }
        }
        Ok(matches)
    }
}

/// Evaluate one request with an independent key scoped to this response.
pub fn evaluate<'a>(
    blinded: &[String],
    terms: impl IntoIterator<Item = &'a [u8; 32]>,
    unresolved_projects: usize,
) -> Result<Response> {
    ensure!(
        (1..=BATCH_SIZE).contains(&blinded.len()),
        "invalid screening batch size"
    );
    let inputs = blinded
        .iter()
        .map(|value| Ok(BlindedElement::deserialize(&decode::<32>(value)?)?))
        .collect::<Result<Vec<_>>>()?;
    let server = VoprfServer::<Ristretto255>::new(&mut OsRng)?;
    let batch = server.batch_blind_evaluate(&mut OsRng, &inputs)?;
    let term_outputs = terms
        .into_iter()
        .map(|term| Ok(STANDARD.encode(server.evaluate(term)?)))
        .collect::<Result<_>>()?;
    Ok(Response {
        public_key: STANDARD.encode(Ristretto255::serialize_elem(server.get_public_key())),
        proof: STANDARD.encode(batch.proof.serialize()),
        evaluations: batch
            .messages
            .iter()
            .map(|value| STANDARD.encode(value.serialize()))
            .collect(),
        term_outputs,
        unresolved_projects,
    })
}

fn decode<const SIZE: usize>(encoded: &str) -> Result<[u8; SIZE]> {
    ensure!(
        encoded.len() == SIZE.div_ceil(3) * 4,
        "invalid screening value length"
    );
    STANDARD
        .decode(encoded)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid screening value length"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_only_terms_and_refuses_a_proof_from_another_batch() {
        let private = ["example matter", "unmentioned person"];
        let terms = private.map(|value| fingerprint(value).unwrap());
        let candidates =
            ["ordinary text", "example matter"].map(|value| fingerprint(value).unwrap());
        let (batch, request) = Batch::blind(&candidates, Vec::new()).unwrap();
        let mut response = evaluate(&request.candidates, &terms, 0).unwrap();
        let encoded = serde_json::to_string(&response).unwrap();
        for term in private {
            assert!(!encoded.contains(term));
            assert!(!encoded.contains(&STANDARD.encode(fingerprint(term).unwrap())));
        }
        assert_eq!(batch.matches(&response).unwrap(), vec![1]);

        let (next_batch, next_request) = Batch::blind(&candidates, Vec::new()).unwrap();
        let next_response = evaluate(&next_request.candidates, &terms, 0).unwrap();
        response.evaluations = next_response.evaluations;
        assert!(next_batch.matches(&response).is_err());
    }

    #[test]
    fn an_encoded_value_of_the_wrong_decoded_length_is_refused() {
        // Unpadded length matches 32 bytes, but it decodes to 33.
        let long = STANDARD.encode([7_u8; 33]);
        assert!(decode::<32>(&long)
            .unwrap_err()
            .to_string()
            .contains("invalid screening value"));
        assert!(decode::<32>("short").is_err());
        assert_eq!(decode::<32>(&STANDARD.encode([7_u8; 32])).unwrap(), [7; 32]);
    }
}
