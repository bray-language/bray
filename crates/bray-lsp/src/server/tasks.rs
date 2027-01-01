use std::collections::{BTreeMap, VecDeque};

use bray_compilation::CancellationToken;
use serde_json::Value;

use super::documents::Cursor;
use super::requests::PendingRequest;
use crate::query::Query;
use crate::workspace::{CompilationRevision, DocumentSnapshot, Workspace};

/// The requests that wait for a worker or run on one.
#[derive(Default)]
pub(super) struct Tasks {
    pending: VecDeque<PendingRequest>,
    active: usize,
    requests: BTreeMap<String, InFlight>,
    last_task: u64,
}

struct InFlight {
    task: u64,
    id: Value,
    uri: String,
    compilation_revision: CompilationRevision,
    /// The cursor of a completion request.
    cursor: Option<Cursor>,
    cancellation: CancellationToken,
}

impl Tasks {
    /// Queues a client request on one document snapshot. A completion request also has the cursor that it is for.
    pub(super) fn queue_request(
        &mut self,
        id: Value,
        document: DocumentSnapshot,
        query: Query,
        cursor: Option<Cursor>,
    ) {
        let task = self.next_task();
        let key = request_key(&id);
        let request = PendingRequest::new(task, id, document, query);

        self.requests.insert(key, InFlight::new(&request, cursor));
        self.pending.push_back(request);
    }

    /// Takes the next request for one of `workers` workers, if one is free for it.
    pub(super) fn start_next(&mut self, workers: usize) -> Option<PendingRequest> {
        if self.active >= workers {
            return None;
        }

        let request = self.pending.pop_front()?;

        self.active += 1;

        Some(request)
    }

    /// Records that a task has ended. Returns whether its result is still wanted.
    pub(super) fn finish(&mut self, task: u64, id: &Value) -> bool {
        self.active -= 1;

        let key = request_key(id);
        let wanted = self.requests.get(&key).is_some_and(|in_flight| in_flight.task == task);

        if wanted {
            self.requests.remove(&key);
        }

        wanted
    }

    /// Stops a request, and returns its identifier if it has no answer yet.
    ///
    /// The worker can take a while to notice, so the caller answers the request instead of waiting for it.
    pub(super) fn cancel_request(&mut self, id: &Value) -> Option<Value> {
        self.requests.remove(&request_key(id)).map(InFlight::stop)
    }

    /// Stops the work for one document, and returns the requests that have no answer yet.
    ///
    /// Completions that still answer the new text go on. The client narrows a list by what the user has typed
    /// meanwhile, so the answer to a request from the start of a word is still wanted later in that word.
    pub(super) fn cancel_document(&mut self, uri: &str, text: Option<&str>) -> Vec<Value> {
        self.stop_requests(|request| {
            let still_answers = text
                .zip(request.cursor.as_ref())
                .is_some_and(|(text, cursor)| cursor.in_text(text).is_some());

            request.uri == uri && !still_answers
        })
    }

    /// Stops everything whose compilation `workspace` has replaced, and returns the requests that have no answer yet.
    ///
    /// Completions go on, because an earlier compilation can answer them.
    pub(super) fn cancel_stale(&mut self, workspace: &Workspace) -> Vec<Value> {
        self.stop_requests(|request| request.cursor.is_none() && !workspace.is_current(&request.compilation_revision))
    }

    pub(super) fn cancel_all(&mut self) {
        for (_, request) in std::mem::take(&mut self.requests) {
            request.stop();
        }
    }

    pub(super) fn is_idle(&self) -> bool {
        self.active == 0 && self.pending.is_empty()
    }

    fn stop_requests(&mut self, outdated: impl Fn(&InFlight) -> bool) -> Vec<Value> {
        self.requests
            .extract_if(.., |_, request| outdated(request))
            .map(|(_, request)| request.stop())
            .collect()
    }

    const fn next_task(&mut self) -> u64 {
        self.last_task += 1;

        self.last_task
    }
}

impl InFlight {
    fn new(task: &PendingRequest, cursor: Option<Cursor>) -> Self {
        // The worker takes the task, so the event loop owns what it needs to cancel it.
        Self {
            task: task.task,
            id: task.id.clone(),
            uri: task.document.uri.clone(),
            compilation_revision: task.document.compilation_revision.clone(),
            cursor,
            cancellation: task.cancellation.clone(),
        }
    }

    /// Stops the task and returns the request that waits for it.
    fn stop(self) -> Value {
        self.cancellation.cancel();

        self.id
    }
}

pub(super) fn request_key(id: &Value) -> String {
    id.to_string()
}
