use super::{Features, MAX_TERMS, MIN_WORDS, WORD_BIT};
use crate::splits::{MailEvidence, input::MAX_BODY_BYTES};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

mod phrases;

pub(super) const ACTIVE_INCIDENT: u8 = 1;
const PUBLICATION: u8 = 1 << 1;
const PROMOTION: u8 = 1 << 2;
const RESOLVED: u8 = 1 << 3;
const SIMULATION: u8 = 1 << 4;
const NEGATION: u8 = 1 << 5;
const PROSPECTIVE: u8 = 1 << 6;
const MAX_HEADER: usize = 512;
const SIMULATION_TERM: u8 = 2;
const EXERCISE_SETTING: u8 = 8;

pub(super) fn valid_context(value: u8) -> bool {
    value == ACTIVE_INCIDENT || value & (ACTIVE_INCIDENT | 0x80) == 0
}

pub(super) fn modality(context: u8) -> u8 {
    context & (NEGATION | PROSPECTIVE)
}

pub(super) fn local_fact(context: u8) -> MailEvidence {
    match context & !(NEGATION | PROSPECTIVE) {
        ACTIVE_INCIDENT => MailEvidence::ActiveIncident,
        SIMULATION => MailEvidence::Drill,
        RESOLVED => MailEvidence::Recovery,
        PROMOTION => MailEvidence::Promotion,
        PUBLICATION => MailEvidence::Publication,
        _ => MailEvidence::Unknown,
    }
}

pub(super) fn agrees_with_fact(context: u8, fact: MailEvidence) -> bool {
    if fact == MailEvidence::Unknown || context == 0 {
        return true;
    }
    // A current-outage description must never erase a local denial, planned
    // exercise, recovery, or publication. Mixed factual contexts also defer.
    if fact == MailEvidence::ActiveIncident {
        return context == ACTIVE_INCIDENT;
    }
    let categorical = context & !(NEGATION | PROSPECTIVE);
    categorical == 0 || local_fact(categorical) == fact
}

pub(super) fn extract(
    owner: &str,
    subject: &str,
    body: &str,
    evidence: Option<MailEvidence>,
) -> Option<Features> {
    if owner.is_empty()
        || owner.len() > MAX_HEADER
        || subject.len() > MAX_HEADER
        || body.len() > MAX_BODY_BYTES
    {
        return None;
    }
    let mut features = Collector {
        namespace: namespace(owner),
        words: BTreeSet::new(),
        cues: Cues::default(),
    };
    features.read_body(body);
    if features.words.len() < 2 {
        return None;
    }
    let corroborating_body =
        features.cues.symptom || features.cues.impact || features.cues.response;
    let subject = subject.trim().to_lowercase();
    // A reply can retain an active-incident subject after the writer resolves it.
    if !["re:", "fw:", "fwd:"]
        .iter()
        .any(|prefix| subject.starts_with(prefix))
    {
        features.read_line(&subject);
    }
    let context = features
        .cues
        .context(corroborating_body, evidence.is_some());
    features.finish(owner, context, evidence)
}

pub(super) fn namespace(owner: &str) -> Sha256 {
    let mut hash = Sha256::new();
    hash.update(b"rail/teach/lexical/v1\0");
    hash.update(owner.to_lowercase().as_bytes());
    hash.update([0]);
    hash
}

pub(super) fn account_tag(owner: &str) -> u64 {
    let digest = namespace(owner).finalize();
    let mut prefix = [0; 8];
    prefix.copy_from_slice(&digest[..8]);
    u64::from_be_bytes(prefix)
}

pub(super) fn term(namespace: &Sha256, word: &str) -> u64 {
    let mut hash = namespace.clone();
    hash.update(word.as_bytes());
    let mut prefix = [0; 8];
    prefix.copy_from_slice(&hash.finalize()[..8]);
    u64::from_be_bytes(prefix) | WORD_BIT
}

struct Collector {
    namespace: Sha256,
    words: BTreeSet<u64>,
    cues: Cues,
}

fn category_bit(fact: MailEvidence) -> u8 {
    1 << fact.code()
}

fn denied_category<'a>(words: impl Iterator<Item = &'a str>) -> u8 {
    let described = words.take(5).find(|word| {
        !matches!(
            *word,
            "a" | "an"
                | "the"
                | "any"
                | "real"
                | "actual"
                | "live"
                | "current"
                | "another"
                | "just"
                | "merely"
                | "yet"
                | "fully"
                | "been"
        )
    });
    match described {
        Some("drill" | "drills" | "simulation" | "simulated" | "exercise" | "demo" | "test") => {
            category_bit(MailEvidence::Drill)
        }
        Some("outage" | "outages" | "incident" | "incidents") => {
            category_bit(MailEvidence::ActiveIncident)
        }
        Some("recovery" | "recovered" | "resolved" | "restored" | "fixed" | "healthy") => {
            category_bit(MailEvidence::Recovery)
        }
        Some("promotion" | "offer" | "discount" | "sale") => category_bit(MailEvidence::Promotion),
        Some("newsletter" | "publication" | "digest") => category_bit(MailEvidence::Publication),
        Some("receipt" | "transaction") => category_bit(MailEvidence::Transactional),
        _ => 0,
    }
}

impl Collector {
    fn read_body(&mut self, body: &str) {
        for line in body.lines() {
            let line = line.trim();
            let lower = line.to_lowercase();
            if line == "--"
                || lower.starts_with("-----original message-----")
                || lower.starts_with("begin forwarded message")
                || lower.contains("---------- forwarded message")
                || (lower.starts_with("on ") && lower.ends_with("wrote:"))
            {
                break;
            }
            if !line.starts_with('>') {
                self.read_line(&lower);
            }
        }
    }

    fn finish(self, owner: &str, context: u8, evidence: Option<MailEvidence>) -> Option<Features> {
        let local = match local_fact(context) {
            MailEvidence::ActiveIncident => MailEvidence::ActiveIncident,
            MailEvidence::Drill if self.cues.corroborated_drill() => MailEvidence::Drill,
            _ => MailEvidence::Unknown,
        };
        let capture = match evidence {
            Some(MailEvidence::Unknown) => local,
            other => other.unwrap_or_default(),
        };
        if self.words.len() < MIN_WORDS
            || evidence.is_some_and(|fact| {
                let kind = if fact == MailEvidence::Unknown {
                    local_fact(context)
                } else {
                    fact
                };
                let denied = self.cues.denied_categories;
                (denied != 0 && (kind == MailEvidence::Unknown || denied & category_bit(kind) != 0))
                    || !agrees_with_fact(context, fact)
            })
        {
            return None;
        }
        let header_terms = if evidence.is_some() { 2 } else { 1 };
        Some(Features {
            format: if evidence.is_some() {
                super::FORMAT_V3
            } else {
                super::FORMAT_V2
            },
            context,
            evidence: capture,
            account_tag: evidence.map(|_| account_tag(owner)),
            words: self
                .words
                .into_iter()
                .take(MAX_TERMS - header_terms)
                .collect(),
        })
    }

    fn read_line(&mut self, line: &str) {
        let mut words = line
            .split_whitespace()
            .filter(|chunk| !locator(chunk))
            .flat_map(|chunk| chunk.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’'))
            .map(|word| word.trim_matches(['\'', '’']))
            .filter(|word| !word.is_empty())
            .peekable();
        let mut previous = "";
        let mut two_back = "";
        while let Some(word) = words.next() {
            let next = words.peek().copied().unwrap_or_default();
            if matches!(word, "drill" | "exercise" | "simulation" | "rehearsal")
                && matches!(previous, "a" | "an" | "the")
                && matches!(
                    two_back,
                    "is" | "running" | "conducting" | "conduct" | "holding"
                )
            {
                self.cues.declared_drill = true;
            }
            if matches!(word, "no" | "not" | "never" | "without")
                || word.ends_with("n't")
                || word.ends_with("n’t")
            {
                self.cues.denied_categories |= denied_category(words.clone());
            }
            if word == "no" && phrases::blocked_impact(words.clone()) {
                self.cues.impact = true;
                self.cues.symptom = true;
                self.cues.current = true;
            } else {
                self.cues.read(previous, word, next);
            }
            two_back = previous;
            previous = word;
            if !(3..=48).contains(&word.len())
                || !word.chars().all(char::is_alphabetic)
                || stop_word(word)
            {
                continue;
            }
            self.words.insert(term(&self.namespace, word));
            if self.words.len() >= MAX_TERMS {
                self.words.pop_last();
            }
        }
    }
}

pub(super) fn locator(chunk: &str) -> bool {
    chunk.contains(['@', '/', '\\'])
        || chunk.as_bytes().windows(3).any(|window| {
            window[0].is_ascii_alphanumeric()
                && window[1] == b'.'
                && window[2].is_ascii_alphanumeric()
        })
}

pub(super) fn stop_word(word: &str) -> bool {
    matches!(
        word,
        "the"
            | "and"
            | "for"
            | "you"
            | "your"
            | "yours"
            | "from"
            | "with"
            | "this"
            | "that"
            | "these"
            | "those"
            | "our"
            | "are"
            | "was"
            | "were"
            | "has"
            | "have"
            | "had"
            | "been"
            | "being"
            | "will"
            | "would"
            | "can"
            | "could"
            | "should"
            | "they"
            | "their"
            | "them"
            | "but"
            | "all"
            | "any"
            | "some"
            | "into"
            | "here"
            | "there"
            | "its"
            | "then"
            | "than"
            | "also"
            | "about"
    ) || mail_boilerplate(word)
}

fn mail_boilerplate(word: &str) -> bool {
    matches!(
        word,
        "please"
            | "thanks"
            | "thank"
            | "hello"
            | "dear"
            | "regards"
            | "best"
            | "sent"
            | "fyi"
            | "click"
            | "link"
            | "view"
            | "unsubscribe"
            | "inc"
    )
}

#[derive(Default)]
struct Cues {
    modifiers: u8,
    denied_categories: u8,
    drill_terms: u8,
    declared_drill: bool,
    changed_state: bool,
    publication_content: bool,
    symptom: bool,
    system: bool,
    impact: bool,
    response: bool,
    current: bool,
}

impl Cues {
    fn corroborated_drill(&self) -> bool {
        // A topic alone is insufficient. Look for explicit enactment or
        // a corroborating simulation term or exercise setting.
        self.declared_drill
            || (self.drill_terms & (SIMULATION_TERM | EXERCISE_SETTING) != 0
                && self.drill_terms.count_ones() >= 2)
    }

    fn read(&mut self, previous: &str, word: &str, next: &str) {
        self.drill_terms |= match word {
            "drill" | "exercise" => 1,
            "simulate" | "simulation" | "simulated" | "simulating" => SIMULATION_TERM,
            "practice" | "practicing" | "rehearse" | "rehearsal" => 4,
            "tabletop" | "sandbox" => EXERCISE_SETTING,
            _ => 0,
        };
        let modifier = phrases::modifier(previous, word, next);
        self.changed_state |= modifier == RESOLVED && word != "healthy";
        self.publication_content |= modifier == PUBLICATION && word != "training";
        self.modifiers |= modifier;
        let symptom = phrases::symptom(previous, word);
        self.symptom |= symptom;
        self.current |= phrases::current(previous, word, next, symptom);
        self.system |= phrases::system(word);
        self.impact |= phrases::impact(word);
        self.response |= phrases::response(previous, word);
    }

    fn context(&self, corroborating_body: bool, capture_reward_context: bool) -> u8 {
        let mut modifiers = self.modifiers;
        if capture_reward_context {
            // "Healthy" describes the current state; recovery needs a change
            // of state. A simulated incident can leave a real service healthy.
            if modifiers & RESOLVED != 0 && !self.changed_state {
                modifiers = (modifiers & !RESOLVED) | NEGATION;
            }
            if self.corroborated_drill() {
                modifiers |= SIMULATION;
                if !self.publication_content {
                    modifiers &= !PUBLICATION;
                }
            }
        }
        if modifiers == 0
            && corroborating_body
            && self.current
            && self.symptom
            && (self.system || self.impact)
            && (self.response || (self.system && self.impact))
        {
            ACTIVE_INCIDENT
        } else {
            modifiers
        }
    }
}
