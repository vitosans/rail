//! A deterministic two-arm contextual bandit for one account, split and
//! criterion revision. Only the actually displayed arm receives a reward.

use super::{
    Features, MAX_EXAMPLES_PER_SCOPE, MailEvidence, RuleDecision, criterion, strongly_matches, text,
};

/// Reverse means the human explicitly chose the other binary filing action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HumanReward {
    Accept,
    Reverse,
}

#[derive(Clone)]
pub struct BanditFeedback {
    pub features: Features,
    pub shown: RuleDecision,
    pub reward: HumanReward,
}

impl BanditFeedback {
    fn human_choice(&self) -> RuleDecision {
        match (self.shown, self.reward) {
            (choice, HumanReward::Accept) => choice,
            (RuleDecision::Include, HumanReward::Reverse) => RuleDecision::Exclude,
            (RuleDecision::Exclude, HumanReward::Reverse) => RuleDecision::Include,
        }
    }
}

const WORD_BUCKETS: usize = 128;
const DIMENSIONS: usize = WORD_BUCKETS + 7;
const MAGIC: &[u8; 4] = b"RBP\x01";
const HEADER_BYTES: usize = MAGIC.len() + 1 + size_of::<u64>();
const ENCODED_BYTES: usize = HEADER_BYTES + 2 * DIMENSIONS * 2;
const SCALE: i32 = 1024;
const MIN_MARGIN: i32 = SCALE / 4;

impl Features {
    fn category_bucket(&self) -> Option<usize> {
        self.evidence
            .code()
            .checked_sub(1)
            .map(|index| WORD_BUCKETS + usize::from(index))
    }

    // A message contributes at most once per bucket regardless of repetition.
    fn word_buckets(&self) -> impl Iterator<Item = usize> {
        let mut bits = self.words.iter().fold(0_u128, |bits, word| {
            bits | (1_u128 << (word % WORD_BUCKETS as u64))
        });
        std::iter::from_fn(move || {
            if bits == 0 {
                return None;
            }
            let index = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            Some(index)
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Returns {
    accepted: u8,
    reversed: u8,
}

impl Returns {
    // One neutral prior observation shrinks sparse estimates towards zero.
    fn mean(self) -> i32 {
        let accepted = i32::from(self.accepted);
        let reversed = i32::from(self.reversed);
        SCALE * (accepted - reversed) / (1 + accepted + reversed)
    }
}

/// Fixed-size reward statistics. The owner replays its bounded retained
/// feedback after removal or eviction. An empty model always defers.
#[derive(Clone)]
pub struct BanditModel {
    updates: u8,
    account_tag: Option<u64>,
    arms: [[Returns; DIMENSIONS]; 2],
}

impl Default for BanditModel {
    fn default() -> Self {
        Self {
            updates: 0,
            account_tag: None,
            arms: [[Returns::default(); DIMENSIONS]; 2],
        }
    }
}

impl BanditModel {
    /// Replay retained feedback in order. Only eligible signed examples from
    /// the first eligible account count towards the per-scope limit.
    #[must_use]
    pub fn fit(events: &[BanditFeedback]) -> Self {
        let mut model = Self::default();
        for event in events {
            model.update(event);
            if model.update_count() == MAX_EXAMPLES_PER_SCOPE {
                break;
            }
        }
        model
    }

    /// Number of eligible evaluations accepted into this account's model.
    #[must_use]
    pub fn update_count(&self) -> usize {
        usize::from(self.updates)
    }

    /// A real human evaluation updates one arm of the policy. An ordinary
    /// demonstration's legacy features have no captured proposal account tag.
    pub fn update(&mut self, event: &BanditFeedback) {
        let Some(tag) = event.features.account_tag else {
            return;
        };
        if self.account_tag.is_some_and(|current| current != tag)
            || self.update_count() >= MAX_EXAMPLES_PER_SCOPE
        {
            return;
        }
        self.account_tag = Some(tag);
        let arm = &mut self.arms[arm_index(event.shown)];
        for index in event
            .features
            .word_buckets()
            .chain(event.features.category_bucket())
        {
            match event.reward {
                HumanReward::Accept => arm[index].accepted += 1,
                HumanReward::Reverse => arm[index].reversed += 1,
            }
        }
        self.updates += 1;
    }

    fn expected_reward(&self, query: &Features, action: RuleDecision) -> i32 {
        let arm = &self.arms[arm_index(action)];
        let (total, words) = query.word_buckets().fold((0, 0), |(total, count), index| {
            (total + arm[index].mean(), count + 1)
        });
        let lexical = total / words;
        match query.category_bucket() {
            Some(index) => (3 * arm[index].mean() + lexical) / 4,
            None => lexical,
        }
    }

    /// Greedily choose the arm with the higher estimated reward if its margin
    /// clears one quarter of the reward scale. Require an applicable human
    /// witness and defer on any conflicting witness. The index identifies the
    /// first supporting event in the caller's bounded, scope-filtered slice.
    #[must_use]
    pub fn propose(
        &self,
        query: &Features,
        events: &[BanditFeedback],
        criterion: &str,
        account_address: &str,
    ) -> Option<(RuleDecision, usize)> {
        if self.updates == 0 || events.is_empty() || events.len() > MAX_EXAMPLES_PER_SCOPE {
            return None;
        }
        let scope = criterion::Scope::new(query, criterion, account_address)?;
        if !scope.has_subjects()
            || query.account_tag != self.account_tag
            || query.account_tag != Some(text::account_tag(account_address))
        {
            return None;
        }
        let margin = self.expected_reward(query, RuleDecision::Include)
            - self.expected_reward(query, RuleDecision::Exclude);
        if margin.abs() < MIN_MARGIN {
            return None;
        }
        let choice = if margin > 0 {
            RuleDecision::Include
        } else {
            RuleDecision::Exclude
        };
        let mut witness = None;
        for (index, event) in events.iter().enumerate() {
            if supports(query, &event.features, &scope) {
                if event.human_choice() != choice {
                    return None;
                }
                witness.get_or_insert(index);
            }
        }
        witness.map(|index| (choice, index))
    }

    /// Version, update count, account namespace, then the two arms' feature counts.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(ENCODED_BYTES);
        bytes.extend_from_slice(MAGIC);
        bytes.push(self.updates);
        bytes.extend_from_slice(&self.account_tag.unwrap_or_default().to_be_bytes());
        for bucket in self.arms.iter().flatten() {
            bytes.extend_from_slice(&[bucket.accepted, bucket.reversed]);
        }
        bytes
    }

    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != ENCODED_BYTES || !bytes.starts_with(MAGIC) {
            return None;
        }
        let updates = bytes[MAGIC.len()];
        if usize::from(updates) > MAX_EXAMPLES_PER_SCOPE {
            return None;
        }
        let tag = u64::from_be_bytes(bytes[MAGIC.len() + 1..HEADER_BYTES].try_into().ok()?);
        if updates == 0 && tag != 0 {
            return None;
        }
        let mut model = Self {
            updates,
            account_tag: (updates > 0).then_some(tag),
            ..Self::default()
        };
        let (values, _) = bytes[HEADER_BYTES..].as_chunks::<2>();
        for (bucket, values) in model.arms.iter_mut().flatten().zip(values) {
            *bucket = Returns {
                accepted: values[0],
                reversed: values[1],
            };
        }
        let observations = |index: usize| {
            model
                .arms
                .iter()
                .map(|arm| usize::from(arm[index].accepted) + usize::from(arm[index].reversed))
                .sum::<usize>()
        };
        let count = usize::from(updates);
        let word_counts = (0..WORD_BUCKETS).map(observations);
        if word_counts.clone().any(|n| n > count)
            || word_counts.sum::<usize>() < count
            || (WORD_BUCKETS..DIMENSIONS).map(observations).sum::<usize>() > count
        {
            return None;
        }
        Some(model)
    }
}

fn arm_index(action: RuleDecision) -> usize {
    match action {
        RuleDecision::Include => 0,
        RuleDecision::Exclude => 1,
    }
}

fn supports(query: &Features, example: &Features, scope: &criterion::Scope) -> bool {
    let kind = query.evidence;
    if query.account_tag != example.account_tag
        || !scope.agrees(example)
        || kind != example.evidence
    {
        return false;
    }
    // A drill can be scheduled or underway with no impact on the live service.
    // Both descriptions support a drill in a general operational filing
    // preference. Preserve modality for narrower subject criteria.
    if text::modality(query.context) != text::modality(example.context)
        && !(kind == MailEvidence::Drill && scope.covers_incident)
    {
        return false;
    }
    // Broad personal and transactional descriptions alone cannot distinguish
    // a note from a friend, a receipt, or an arbitrary security notification.
    match kind {
        MailEvidence::ActiveIncident
        | MailEvidence::Drill
        | MailEvidence::Recovery
        | MailEvidence::Publication
        | MailEvidence::Promotion => true,
        MailEvidence::Unknown | MailEvidence::Transactional | MailEvidence::Personal => {
            strongly_matches(query, example, None)
        }
    }
}
