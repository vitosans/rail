-- Rail schema v15: indexes for sidebar counts, single-account keyset paging,
-- unfetched bodies, ranked address suggestions, and provider draft lookups.
-- Additive only.

CREATE INDEX IF NOT EXISTS folders_by_account_kind ON folders(account_id, kind);
CREATE INDEX IF NOT EXISTS message_folders_by_folder_msg ON message_folders(folder_id, message_id);
CREATE INDEX IF NOT EXISTS threads_by_account_date ON threads(account_id, last_date DESC, id DESC);
CREATE INDEX IF NOT EXISTS threads_starred_all
  ON threads(last_date DESC, id DESC, account_id, unread_count)
  WHERE is_starred = 1;
CREATE INDEX IF NOT EXISTS threads_unread ON threads(account_id, id) WHERE unread_count > 0;
CREATE INDEX IF NOT EXISTS messages_without_body_date
  ON messages(account_id, internal_date DESC)
  WHERE body_fetched_at IS NULL;
CREATE INDEX IF NOT EXISTS addresses_by_rank ON addresses(hits DESC, last_seen DESC, address);
CREATE INDEX IF NOT EXISTS drafts_by_account_remote_msg
  ON drafts(account_id, remote_message_id)
  WHERE remote_message_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS drafts_by_account_remote_draft
  ON drafts(account_id, remote_draft_id)
  WHERE remote_draft_id IS NOT NULL;
