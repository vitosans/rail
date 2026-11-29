//! A selected suggestion is read-only. Only a checked, explicitly accepted or
//! reversed suggestion can add a signed event to the local lesson ledger.
use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};

use super::{SplitStoreError, mail_evidence, personal, types::StoreResult};
use crate::ops::splits::{
    SplitTeachAction, SplitTeachEpoch, SplitTeachProposal, SplitTeachProposalSource,
};
use crate::splits::personalization::{
    BanditFeedback, BanditModel, Features, HumanReward, extract_with_evidence,
};
use crate::splits::{
    ConfigRevision, MailEvidence, PreparedInput, ResolutionKind, ResolutionSource, RuleDecision,
    RulesRevision, SplitId, SplitResolution, ThreadRef,
};

mod worker;
pub use worker::{Point, Trained};
pub(crate) use worker::{
    Scores, apply_point, apply_scores, candidate, evidence_available, finish_overflow,
    pending_point, publish, rescore,
};

#[derive(Clone)]
pub(super) struct Captured {
    pub(super) features: Features,
    pub(super) fact: MailEvidence,
    pub(super) shown: RuleDecision,
}

pub(super) fn legacy(conn: &Connection) -> rusqlite::Result<bool> {
    #[cfg(any(test, feature = "test-gates"))]
    return Ok(crate::store::migrations::split_layout_version(conn)? < 20);
    #[cfg(not(any(test, feature = "test-gates")))]
    {
        let _ = conn;
        Ok(false)
    }
}

struct Events {
    feedback: Vec<BanditFeedback>,
    ordinals: Vec<i64>,
    supported: bool,
}

pub(crate) fn has_work(conn: &Connection) -> StoreResult<bool> {
    if legacy(conn)? {
        return Ok(false);
    }
    Ok(conn
        .prepare_cached(
            "SELECT 1 WHERE EXISTS(SELECT 1 FROM split_reward_models WHERE wanted<>active)
        OR EXISTS(SELECT 1 FROM split_reward_recheck)",
        )?
        .exists([])?)
}

fn events(
    conn: &Connection,
    account: i64,
    split: &str,
    cutoff: i64,
    omit: Option<i64>,
) -> StoreResult<Events> {
    let mut query = conn.prepare_cached("SELECT ordinal,shown,decision,features FROM split_personal_examples
        WHERE account_id=?1 AND split_id=?2 AND shown IS NOT NULL AND ordinal<=?3 AND thread_id IS NOT ?4
        ORDER BY ordinal LIMIT 129")?;
    let mut rows = query.query(params![account, split, cutoff, omit])?;
    let mut out = Events {
        feedback: Vec::new(),
        ordinals: Vec::new(),
        supported: true,
    };
    while let Some(row) = rows.next()? {
        let Some(features) = Features::decode(&row.get::<_, Vec<u8>>(3)?) else {
            out.supported = false;
            break;
        };
        let shown = personal::decision(row.get(1)?)?;
        let reward = if shown == personal::decision(row.get(2)?)? {
            HumanReward::Accept
        } else {
            HumanReward::Reverse
        };
        out.feedback.push(BanditFeedback {
            features,
            shown,
            reward,
        });
        out.ordinals.push(row.get(0)?);
    }
    if out.feedback.len() > crate::splits::personalization::MAX_EXAMPLES_PER_SCOPE {
        out.supported = false;
    }
    Ok(out)
}

struct Policy {
    active: i64,
    wanted: i64,
    cutoff: i64,
    criterion: String,
    weights: Option<Vec<u8>>,
}

impl Policy {
    fn read(conn: &Connection, account: i64, split: &str) -> StoreResult<Option<Self>> {
        Ok(conn
            .prepare_cached(
                "SELECT coalesce(m.active,0),coalesce(m.wanted,0),
            coalesce(m.last_ordinal,0),d.question,m.weights FROM split_definitions d
            LEFT JOIN split_reward_models m ON m.account_id=?1 AND m.split_id=d.id
            WHERE d.id=?2 AND d.enabled=1 AND d.question_hash<>''",
            )?
            .query_row(params![account, split], |r| {
                Ok(Self {
                    active: r.get(0)?,
                    wanted: r.get(1)?,
                    cutoff: r.get(2)?,
                    criterion: r.get(3)?,
                    weights: r.get(4)?,
                })
            })
            .optional()?)
    }

    fn vote(
        &self,
        conn: &Connection,
        thread: &ThreadRef,
        split: &str,
        query: &Features,
    ) -> StoreResult<Option<(RuleDecision, i64)>> {
        let Some(bytes) = &self.weights else {
            return Ok(None);
        };
        let Some(model) = BanditModel::decode(bytes) else {
            return Ok(None);
        };
        let retained = events(
            conn,
            thread.account_id,
            split,
            self.cutoff,
            Some(thread.thread_id),
        )?;
        if !retained.supported {
            return Ok(None);
        }
        Ok(model
            .propose(
                query,
                &retained.feedback,
                &self.criterion,
                &thread.account_address,
            )
            .map(|(decision, index)| (decision, retained.ordinals[index])))
    }
}

pub(super) struct Selected {
    input: PreparedInput,
    pub(super) features: Features,
    fact: MailEvidence,
    input_version: (i64, i64, Option<String>),
}

/// Server-only proof from the reader. The writer rechecks the point keys before using it.
#[derive(Clone)]
pub struct Admission {
    pub(super) captured: Option<Captured>,
    input_version: (i64, i64, Option<String>),
    proposal: SplitTeachProposal,
    fact: MailEvidence,
    resolution: SplitResolution,
    versions: (i64, i64),
}

pub(super) fn versions(conn: &Connection, account: i64, split: SplitId) -> StoreResult<(i64, i64)> {
    Ok(conn
        .prepare_cached(
            "SELECT active,wanted FROM split_reward_models WHERE account_id=?1 AND split_id=?2",
        )?
        .query_row(params![account, split.to_string()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?
        .unwrap_or_default())
}

impl Admission {
    pub(super) fn check(
        &self,
        conn: &Connection,
        thread: &ThreadRef,
        split: SplitId,
        resolution: &SplitResolution,
        proposal: &SplitTeachProposal,
    ) -> StoreResult<()> {
        let current = super::common::current_input(conn, thread.thread_id)?;
        if current.as_ref() != Some(&self.input_version)
            || proposal != &self.proposal
            || self.resolution != *resolution
            || self.fact != mail_evidence::for_thread(conn, thread)?
            || self.versions != versions(conn, thread.account_id, split)?
        {
            return Err(SplitStoreError::Conflict);
        }
        Ok(())
    }
}

impl Selected {
    pub(super) fn read(conn: &Connection, thread: &ThreadRef) -> StoreResult<Option<Self>> {
        if legacy(conn)? {
            return Ok(None);
        }
        let Some(input) = personal::bounded_input(conn, thread)? else {
            return Ok(None);
        };
        Self::from_input(conn, input)
    }

    pub(super) fn from_input(conn: &Connection, input: PreparedInput) -> StoreResult<Option<Self>> {
        let thread = &input.thread;
        let fact = mail_evidence::for_thread(conn, thread)?;
        let Some(input_version) = super::common::current_input(conn, thread.thread_id)? else {
            return Ok(None);
        };
        Ok(
            extract_with_evidence(&input.canonical, fact).map(|features| Self {
                input,
                features,
                fact,
                input_version,
            }),
        )
    }

    pub(super) fn proposal(
        &self,
        conn: &Connection,
        split: SplitId,
        resolution: &SplitResolution,
        revision: &ConfigRevision,
        rules: RulesRevision,
        epoch: SplitTeachEpoch,
    ) -> StoreResult<Option<SplitTeachProposal>> {
        let key = split.to_string();
        let thread = &self.input.thread;
        let Some(policy) = Policy::read(conn, thread.account_id, &key)? else {
            return Ok(None);
        };
        if resolution.source.is_manual() || resolution.source == ResolutionSource::Filter {
            return Ok(None);
        }
        let (action, source) =
            policy.proposed_action(conn, thread, &key, &self.features, resolution)?;
        let token = ConfigRevision::from_bytes(&serde_json::to_vec(&(
            "split-teach-proposal-v1",
            thread,
            split,
            revision,
            rules,
            epoch,
            &self.input_version,
            &self.input.canonical.hash,
            self.fact,
            policy.active,
            policy.wanted,
            resolution,
            action,
            source,
        ))?);
        Ok(Some(SplitTeachProposal {
            action,
            source,
            token,
            model_version: policy.active,
        }))
    }

    #[cfg(test)]
    pub(super) fn admit(
        self,
        conn: &Connection,
        split: SplitId,
        proposal: &SplitTeachProposal,
        resolution: SplitResolution,
    ) -> StoreResult<Admission> {
        let shown = match proposal.action {
            SplitTeachAction::Include => Some(RuleDecision::Include),
            SplitTeachAction::Exclude => Some(RuleDecision::Exclude),
            SplitTeachAction::Abstain => None,
        };
        Ok(Admission {
            input_version: self.input_version,
            proposal: proposal.clone(),
            fact: self.fact,
            resolution,
            versions: versions(conn, self.input.thread.account_id, split)?,
            captured: shown.map(|shown| Captured {
                features: self.features,
                fact: self.fact,
                shown,
            }),
        })
    }
}

impl Policy {
    fn proposed_action(
        &self,
        conn: &Connection,
        thread: &ThreadRef,
        split: &str,
        features: &Features,
        resolution: &SplitResolution,
    ) -> StoreResult<(SplitTeachAction, SplitTeachProposalSource)> {
        Ok(
            if self.active != self.wanted || (self.wanted > 0 && self.weights.is_none()) {
                (SplitTeachAction::Abstain, SplitTeachProposalSource::Learned)
            } else if let Some((vote, _)) = self.vote(conn, thread, split, features)? {
                let action = match vote {
                    RuleDecision::Include => SplitTeachAction::Include,
                    RuleDecision::Exclude => SplitTeachAction::Exclude,
                };
                (action, SplitTeachProposalSource::Learned)
            } else {
                initial_action(resolution, self.wanted != 0)
            },
        )
    }
}

// In a cold scope the user may explicitly teach against the current filing.
// "Leave out" is a displayed proposal, never approval to file unseen mail.
fn initial_action(
    resolution: &SplitResolution,
    learned: bool,
) -> (SplitTeachAction, SplitTeachProposalSource) {
    use SplitTeachProposalSource::{CurrentFiling, Learned, Practice};
    match (resolution.kind, resolution.source) {
        (ResolutionKind::Included, ResolutionSource::Jev | ResolutionSource::Personal) => {
            (SplitTeachAction::Include, CurrentFiling)
        }
        (ResolutionKind::Excluded, ResolutionSource::Jev | ResolutionSource::Personal) => {
            (SplitTeachAction::Exclude, CurrentFiling)
        }
        _ if learned => (SplitTeachAction::Abstain, Learned),
        _ => (SplitTeachAction::Exclude, Practice),
    }
}

pub(super) fn proposals(
    conn: &Connection,
    thread: &ThreadRef,
    resolutions: &BTreeMap<SplitId, SplitResolution>,
    revision: &ConfigRevision,
    rules: RulesRevision,
    epoch: SplitTeachEpoch,
) -> StoreResult<BTreeMap<SplitId, SplitTeachProposal>> {
    let mut out = BTreeMap::new();
    if let Some(selected) = Selected::read(conn, thread)? {
        for (&split, resolution) in resolutions {
            if let Some(proposal) =
                selected.proposal(conn, split, resolution, revision, rules, epoch)?
            {
                out.insert(split, proposal);
            }
        }
    }
    Ok(out)
}
