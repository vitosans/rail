//! Method name to handler. Each handler takes the typed request of its `Operation` and returns
//! the typed response; the registry does the JSON on either side.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::context::DaemonContext;
use super::server::ServerState;
use super::wire::{
    INVALID_PARAMS, METHOD_NOT_FOUND, Notification, Request, Response, RpcError, encode_frame,
};
use crate::ops::op::Operation;
use crate::ops::{BrowserEnv, OpError};

type Reply = Pin<Box<dyn Future<Output = Result<Value, OpError>> + Send>>;
type Handler = Box<dyn Fn(Call, Value) -> Result<Reply, OpError> + Send + Sync>;

/// Everything a handler may use: the context, the server's own state and the connection that
/// asked.
#[derive(Clone)]
pub(crate) struct Call {
    pub ctx: Arc<DaemonContext>,
    pub server: Arc<ServerState>,
    pub caller: Caller,
}

/// One connection's `sync.progress` watch: at most one live subscriber, held by every request
/// that asked for it. A request whose wake failed lets go; the watch ends when the last
/// holder lets go (a successful request never does: its watch lasts with the connection).
#[derive(Default)]
pub(crate) struct Watch {
    /// The live subscriber's id, read by the subscriber itself; 0 when there is none.
    live: AtomicU64,
    /// The live id and how many requests hold it.
    holders: Mutex<(u64, usize)>,
}

impl Watch {
    /// Hold the watch. `(id, true)` when there was none and the caller must subscribe with
    /// `fresh` as its id; `(id, false)` when it joined the live one.
    pub(crate) fn join(&self, fresh: u64) -> (u64, bool) {
        let mut holders = self.holders.lock().unwrap_or_else(PoisonError::into_inner);
        if holders.1 > 0 {
            holders.1 += 1;
            return (holders.0, false);
        }
        *holders = (fresh, 1);
        self.live.store(fresh, Ordering::SeqCst);
        (fresh, true)
    }

    /// Let go of the watch `id`; the last holder ends it.
    pub(crate) fn leave(&self, id: u64) {
        let mut holders = self.holders.lock().unwrap_or_else(PoisonError::into_inner);
        if holders.0 != id || holders.1 == 0 {
            return;
        }
        holders.1 -= 1;
        if holders.1 == 0 {
            *holders = (0, 0);
            self.live.store(0, Ordering::SeqCst);
        }
    }

    /// True while `id` is the live subscriber. Lock-free: the board calls it under its lock.
    pub(crate) fn is_live(&self, id: u64) -> bool {
        id != 0 && self.live.load(Ordering::SeqCst) == id
    }
}

/// The connection a request came from, for notifications.
#[derive(Clone)]
pub(crate) struct Caller {
    /// Weak, so a detached pending task never keeps a closed connection's writer (and socket)
    /// alive.
    frames: mpsc::WeakUnboundedSender<Vec<u8>>,
    /// The display and browser the connection's hello named (checked).
    browser: BrowserEnv,
    /// The connection's `sync.progress` watch, shared by every request of one connection.
    watching: Arc<Watch>,
}

impl Caller {
    pub(crate) fn new(frames: mpsc::UnboundedSender<Vec<u8>>, browser: BrowserEnv) -> Self {
        Self {
            frames: frames.downgrade(),
            browser,
            watching: Arc::default(),
        }
    }

    /// This caller, sharing the connection's `sync.progress` watch.
    pub(crate) fn sharing_watch(mut self, watching: Arc<Watch>) -> Self {
        self.watching = watching;
        self
    }

    pub(crate) fn watching(&self) -> &Watch {
        &self.watching
    }

    pub(crate) fn browser(&self) -> &BrowserEnv {
        &self.browser
    }

    /// False once the connection has gone.
    pub(crate) fn is_open(&self) -> bool {
        self.frames.upgrade().is_some()
    }

    /// Every request on a socket shares this identity, including after disconnect.
    pub(crate) fn same_connection(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.watching, &other.watching)
    }

    /// Send a notification. A connection that has gone, or a frame that cannot be encoded, is
    /// logged (method only, never the content) and the operation carries on.
    pub(crate) fn notify(&self, method: &str, params: &impl Serialize) {
        let frame = serde_json::to_value(params)
            .map_err(|e| e.to_string())
            .and_then(|params| {
                encode_frame(&Notification::new(method, params)).map_err(|e| e.to_string())
            });
        match frame {
            Ok(frame) => match self.frames.upgrade() {
                Some(frames) if frames.send(frame).is_ok() => {}
                _ => tracing::debug!(method, "the client is gone; notification dropped"),
            },
            Err(error) => tracing::warn!(method, error, "could not encode a notification"),
        }
    }
}

#[derive(Default)]
pub(crate) struct Registry {
    handlers: HashMap<&'static str, Handler>,
}

impl Registry {
    pub(crate) fn register<O, F, Fut>(&mut self, handler: F)
    where
        O: Operation,
        F: Fn(Call, O::Request) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<O::Response, OpError>> + Send + 'static,
    {
        let handler = Arc::new(handler);
        let wrapped: Handler = Box::new(move |call, params| {
            let request: O::Request =
                serde_json::from_value(params).map_err(|e| OpError::invalid_params(&e))?;
            let handler = handler.clone();
            Ok(Box::pin(async move {
                let response = handler(call, request).await?;
                serde_json::to_value(response).map_err(|e| OpError::internal(e.to_string()))
            }))
        });
        self.handlers.insert(O::NAME, wrapped);
    }

    #[cfg(test)]
    pub(crate) fn names(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self.handlers.keys().copied().collect();
        names.sort_unstable();
        names
    }

    /// Run the handler for `request` and build its response. Never fails: every problem is
    /// a JSON-RPC error in the response.
    pub(crate) async fn dispatch(&self, call: Call, request: Request) -> Response {
        let Some(handler) = self.handlers.get(request.method.as_str()) else {
            let message = format!("no operation named {:?}", request.method);
            return Response::err(Some(request.id), RpcError::new(METHOD_NOT_FOUND, message));
        };
        let params = match request.params {
            Value::Null => json!({}),
            params => params,
        };
        let reply = match handler(call, params) {
            Ok(reply) => reply,
            Err(error) => {
                let mut rpc = RpcError::from_op(&error);
                rpc.code = INVALID_PARAMS;
                return Response::err(Some(request.id), rpc);
            }
        };
        match reply.await {
            Ok(result) => Response::ok(request.id, result),
            Err(error) => Response::err(Some(request.id), RpcError::from_op(&error)),
        }
    }
}
