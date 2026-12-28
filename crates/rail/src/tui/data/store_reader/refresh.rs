//! Ordered reads for startup and store-change notifications.

use super::{ListRequest, MailEvent, StoreReader, sidebar};
use crate::tui::app::{Effect, TaskSink};
use crate::tui::data::{job, refresh_job, send};

impl StoreReader {
    /// Publish the first page before starting sidebar counts on the same connection.
    pub fn initial_list(&self, list: ListRequest, sidebar_seq: u64) -> Effect {
        Self::newest(&self.latest_list, list.seq);
        Self::newest(&self.latest_sidebar, sidebar_seq);
        let reader = self.clone();
        job(move |sink| async move {
            reader.list_then_sidebar(list, sidebar_seq, &sink).await;
        })
    }

    async fn list_then_sidebar(&self, list: ListRequest, sidebar_seq: u64, sink: &TaskSink) {
        let (addresses, names) = (list.addresses.clone(), list.names.clone());
        let (saved, utc_offset) = (list.saved_all.clone(), list.utc_offset);
        send(sink, self.read_list(list).await);
        let gate = Some((self.latest_sidebar.clone(), sidebar_seq));
        let result = self
            .read_on(&self.conn, gate, move |store| {
                sidebar(store, &addresses, &names, &saved, utc_offset)
            })
            .await;
        send(
            sink,
            MailEvent::Sidebar {
                seq: sidebar_seq,
                result,
            },
        );
    }

    /// Publish the list, sidebar and optional open thread, then signal the end of this refresh.
    pub fn refresh(
        &self,
        list: ListRequest,
        sidebar_seq: u64,
        thread: Option<(u64, i64)>,
        end: u64,
    ) -> Effect {
        Self::newest(&self.latest_list, list.seq);
        Self::newest(&self.latest_sidebar, sidebar_seq);
        if let Some((seq, _)) = thread {
            Self::newest(&self.latest_thread, seq);
        }
        let reader = self.clone();
        refresh_job(end, move |sink| async move {
            reader.list_then_sidebar(list, sidebar_seq, &sink).await;
            if let Some((seq, thread_id)) = thread {
                send(&sink, reader.read_thread(seq, thread_id).await);
            }
        })
    }
}
