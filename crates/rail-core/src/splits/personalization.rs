//! Bounded local comparison of explicitly taught conversation examples.
//!
//! The caller supplies examples from one account, split and criterion revision.
//! A missing decision leaves the ordinary split resolver in charge.

use super::{CanonicalInput, MailEvidence, RuleDecision};
use std::cmp::Ordering;

mod bandit;
mod criterion;
mod text;

pub use bandit::{BanditFeedback, BanditModel, HumanReward};

pub const MAX_TERMS: usize = 64;
pub const MAX_EXAMPLES_PER_SCOPE: usize = 128;
const MIN_WORDS: usize = 4;
// Change the version when persisted feature or context semantics change.
const FORMAT_V1: u64 = 0x4c01_0000_0000_0000;
const FORMAT_V2: u64 = 0x4c02_0000_0000_0000;
const FORMAT_V3: u64 = 0x4c03_0000_0000_0000;
const WORD_BIT: u64 = 1 << 63;

/// Private derived data. The ordered words are account-namespaced hashes. The
/// first encoded term carries the feature format and the document's context.
/// Deliberately has no Debug, Display or general serialization implementation.
#[derive(Clone, PartialEq, Eq)]
pub struct Features {
    format: u64,
    context: u8,
    evidence: MailEvidence,
    account_tag: Option<u64>,
    words: Vec<u64>,
}

impl Features {
    /// Versioned header, optional account tag, and ascending hashed words.
    /// All fields are big-endian and the complete encoding is at most 512 bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity((self.words.len() + 2) * 8);
        let header = self.format | (u64::from(self.evidence.code()) << 8) | u64::from(self.context);
        bytes.extend_from_slice(&header.to_be_bytes());
        if let Some(tag) = self.account_tag {
            bytes.extend_from_slice(&tag.to_be_bytes());
        }
        for word in &self.words {
            bytes.extend_from_slice(&word.to_be_bytes());
        }
        bytes
    }

    /// Reject malformed and unknown versions so callers can fall back locally.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (terms, rest) = bytes.as_chunks::<8>();
        if !rest.is_empty() || !(MIN_WORDS + 1..=MAX_TERMS).contains(&terms.len()) {
            return None;
        }
        let (header, words) = terms.split_first()?;
        let header = u64::from_be_bytes(*header);
        let context = header as u8;
        let format = header & !0xffff;
        if !text::valid_context(context) {
            return None;
        }
        let evidence = MailEvidence::from_code((header >> 8) as u8)?;
        let (account_tag, words) = match format {
            FORMAT_V1 | FORMAT_V2 if evidence == MailEvidence::Unknown => (None, words),
            FORMAT_V3 if words.len() > MIN_WORDS && text::agrees_with_fact(context, evidence) => {
                let (tag, words) = words.split_first()?;
                (Some(u64::from_be_bytes(*tag)), words)
            }
            _ => return None,
        };
        let words: Vec<_> = words.iter().copied().map(u64::from_be_bytes).collect();
        if words[0] & WORD_BIT == 0 || !words.windows(2).all(|pair| pair[0] < pair[1]) {
            return None;
        }
        Some(Self {
            format,
            context,
            evidence,
            account_tag,
            words,
        })
    }
}

/// Use the newest received message's authored body and current subject.
/// Missing, truncated, quoted-only and outgoing evidence cannot train or vote.
#[must_use]
pub fn extract(input: &CanonicalInput) -> Option<Features> {
    extract_context(input, None)
}

fn extract_context(input: &CanonicalInput, evidence: Option<MailEvidence>) -> Option<Features> {
    if !input.completeness.is_complete() || input.state["schema_version"].as_u64()? != 1 {
        return None;
    }
    let message = input.state["messages"].as_array()?.last()?;
    if message["direction"].as_str()? != "received" {
        return None;
    }
    text::extract(
        input.state["account_owner"].as_str()?,
        message["subject"].as_str()?,
        message["body_text"].as_str()?,
        evidence,
    )
}

/// Capture the context of a displayed action or an arrival. A factual
/// description can refine ambiguous local wording. Contradictory evidence
/// and incomplete or quoted-only messages are ineligible for training or use.
#[must_use]
pub fn extract_with_evidence(input: &CanonicalInput, evidence: MailEvidence) -> Option<Features> {
    extract_context(input, Some(evidence))
}

/// Compare recurring text templates when no criterion is supplied.
#[must_use]
pub fn decide(query: &Features, examples: &[(RuleDecision, Features)]) -> Option<RuleDecision> {
    vote(query, examples, None).map(|(decision, _)| decision)
}

/// A single strong example can vote either way. A paraphrased operational
/// incident also needs affirmative current evidence and scope from the user's
/// criterion. Hash specific criterion terms with the canonical account address.
/// A disagreement among eligible examples always leaves the decision open.
#[must_use]
pub fn decide_for_criterion(
    query: &Features,
    examples: &[(RuleDecision, Features)],
    criterion: &str,
    account_address: &str,
) -> Option<RuleDecision> {
    decide_for_criterion_with_witness(query, examples, criterion, account_address)
        .map(|(decision, _)| decision)
}

/// Also return the index of the first supporting example in the supplied
/// order. The witness is valid for this exact collection of lessons.
#[must_use]
pub fn decide_for_criterion_with_witness(
    query: &Features,
    examples: &[(RuleDecision, Features)],
    criterion: &str,
    account_address: &str,
) -> Option<(RuleDecision, usize)> {
    let scope = criterion::Scope::new(query, criterion, account_address)?;
    vote(query, examples, Some(&scope))
}

fn vote(
    query: &Features,
    examples: &[(RuleDecision, Features)],
    scope: Option<&criterion::Scope>,
) -> Option<(RuleDecision, usize)> {
    if examples.len() > MAX_EXAMPLES_PER_SCOPE {
        return None;
    }
    let mut witness = None;
    for (index, (label, example)) in examples.iter().enumerate() {
        if strongly_matches(query, example, scope) {
            if witness.is_some_and(|(previous, _)| previous != *label) {
                return None;
            }
            witness.get_or_insert((*label, index));
        }
    }
    witness
}

fn strongly_matches(left: &Features, right: &Features, scope: Option<&criterion::Scope>) -> bool {
    if left.context != right.context {
        return false;
    }
    if let Some(scope) = scope {
        if !scope.agrees(right) {
            return false;
        }
        if left.context == text::ACTIVE_INCIDENT && scope.covers_incident {
            return true;
        }
    }
    // Require at least four content words and 75% coverage of both sides.
    // Containment of a short template in a different message is insufficient.
    let longer = left.words.len().max(right.words.len());
    let required = 4.max((3 * longer).div_ceil(4));
    if required > left.words.len().min(right.words.len()) {
        return false;
    }
    let (mut l, mut r, mut shared) = (0, 0, 0);
    while l < left.words.len() && r < right.words.len() {
        match left.words[l].cmp(&right.words[r]) {
            Ordering::Less => l += 1,
            Ordering::Greater => r += 1,
            Ordering::Equal => {
                shared += 1;
                if shared >= required {
                    return true;
                }
                l += 1;
                r += 1;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests;
