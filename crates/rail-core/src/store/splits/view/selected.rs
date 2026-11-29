use super::route::{route_outcome, visible_memberships};
use super::*;
use crate::splits::RoutingSender;
use crate::splits::{RouteOutcome, ThreadRef};
use crate::store::splits::{input, lifecycle};

/// This point resolution is valid only in the caller's read or write transaction.
pub(in crate::store::splits) struct SelectedThread {
    state: ThreadState,
    definitions: Vec<DefinitionState>,
    error: bool,
    pub(in crate::store::splits) anchor: Option<RoutingSender>,
}

impl SelectedThread {
    pub(in crate::store::splits) fn load(
        conn: &Connection,
        thread: &ThreadRef,
        runtime: &RuntimeState,
        active_ids: &str,
    ) -> Result<Self> {
        check_selection_limits(conn, thread.thread_id)?;
        let point = format!("t.id=?1 AND {}", lifecycle::CONFIGURED_THREAD);
        if !conn
            .prepare_cached(&eligibility_sql(&point))?
            .exists(params![thread.thread_id, false])?
        {
            return Err(SplitStoreError::Conflict);
        }
        let mut state = thread_state(conn, thread.thread_id)?.ok_or(SplitStoreError::NotFound)?;
        state.selected_messages = true;
        let anchor = match (&state.sender, &state.domain) {
            (Some(address), Some(domain)) => Some(RoutingSender {
                address: address.clone(),
                domain: domain.clone(),
            }),
            (None, None) => input::find_anchor(conn, thread)?,
            _ => return Err(SplitStoreError::InvalidInput),
        };
        if let Some(sender) = &anchor {
            state.sender = Some(sender.address.clone());
            state.domain = Some(sender.domain.clone());
        }
        let definitions = definitions(conn, &state, &runtime.model, Some(active_ids))?;
        let error = current_error(conn, &state, runtime.generation.0)?;
        Ok(Self {
            state,
            definitions,
            error,
            anchor,
        })
    }

    pub(in crate::store::splits) fn resolutions(
        &self,
        conn: &Connection,
        overlay: &[RuleChange],
    ) -> Result<BTreeMap<SplitId, SplitResolution>> {
        self.resolve_selected(conn, overlay, true)
    }

    pub(in crate::store::splits) fn resolution_for(
        &self,
        conn: &Connection,
        split: SplitId,
        overlay: &[RuleChange],
    ) -> Result<SplitResolution> {
        let definition = self
            .definitions
            .iter()
            .find(|d| d.id == split)
            .ok_or(SplitStoreError::NotFound)?;
        resolve_definition(
            conn,
            &self.state,
            definition,
            overlay,
            true,
            self.error,
            true,
        )
    }

    fn resolve_selected(
        &self,
        conn: &Connection,
        overlay: &[RuleChange],
        include_personal: bool,
    ) -> Result<BTreeMap<SplitId, SplitResolution>> {
        self.definitions
            .iter()
            .map(|definition| {
                Ok((
                    definition.id,
                    resolve_definition(
                        conn,
                        &self.state,
                        definition,
                        overlay,
                        true,
                        self.error,
                        include_personal,
                    )?,
                ))
            })
            .collect()
    }

    pub(in crate::store::splits) fn project_choice(
        &self,
        tx: &Transaction<'_>,
        change: &RuleChange,
    ) -> Result<()> {
        for (split, resolution) in self.resolve_selected(tx, std::slice::from_ref(change), false)? {
            write_resolution(tx, self.state.id, split, &resolution)?;
        }
        Ok(())
    }

    pub(in crate::store::splits) fn route_effect(
        &self,
        conn: &Connection,
        thread: &ThreadRef,
        change: &RuleChange,
        decision: RuleDecision,
    ) -> Result<(u64, RouteOutcome)> {
        let before = self.resolutions(conn, &[])?;
        let mut after = before.clone();
        // This conversation rule can change only its own split.
        after.insert(
            change.split_id,
            self.resolution_for(conn, change.split_id, std::slice::from_ref(change))?,
        );
        let removing = self
            .definitions
            .iter()
            .filter(|d| d.remove_from_unsorted)
            .map(|d| d.id)
            .collect();
        let changed = visible_memberships(&before, &removing, true)
            != visible_memberships(&after, &removing, true);
        let source = (decision == RuleDecision::Exclude).then_some(change.split_id);
        let destination = (decision == RuleDecision::Include).then_some(change.split_id);
        Ok((
            u64::from(changed),
            route_outcome(thread, &after, source, destination)?,
        ))
    }
}

fn check_selection_limits(conn: &Connection, thread_id: i64) -> Result<()> {
    // Bound filters and anchor ordering even on pathological conversations. The indexed
    // size witness visits at most 101 entries in the one selected thread.
    if conn
        .prepare_cached("SELECT 1 FROM messages WHERE thread_id=?1 LIMIT 1 OFFSET 100")?
        .exists([thread_id])?
    {
        return Err(SplitStoreError::InputLimited);
    }
    // Folder and snooze relationships affect Inbox authority. Header-only rules and the
    // first sender may parse these fields, so measure byte lengths before decoding them.
    if !count_projection::selected_sources_within_budget(conn, thread_id)?
        || conn
            .prepare_cached(
                "SELECT 1 FROM messages WHERE thread_id=?1 AND
                 octet_length(subject)+octet_length(from_json)+octet_length(to_json)+
                 octet_length(cc_json)+octet_length(bcc_json)>65536 LIMIT 1",
            )?
            .exists([thread_id])?
    {
        return Err(SplitStoreError::RelatedInputLimited);
    }
    Ok(())
}
