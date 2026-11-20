//! Running the App: performing its Effects through the ports, either on a
//! background worker (the interactive TUI, which must stay responsive while `gh`
//! runs) or synchronously until nothing is pending (`den --dump`, and the seam-2
//! test harness).

use crate::{
    app::{App, Effect, Event, LogLevel, LogRecord, ViewModel},
    ports::{Ports, perform},
};
use std::{
    collections::VecDeque,
    sync::mpsc::{self, Receiver, SyncSender, TrySendError},
    thread,
};

/// How many Effects the worker's channel holds.
const EFFECT_QUEUE_CAPACITY: usize = 16;
/// How many more Effects may wait on the UI side while the channel is full,
/// before new ones are refused. Effects follow keypresses, so reaching this
/// means the worker has been stuck for a long time.
const MAX_WAITING_EFFECTS: usize = 1024;
/// How many finished-operation Events may wait for the UI thread.
const EVENT_QUEUE_CAPACITY: usize = 16;

/// Writes a Log effect to the structured log.
pub fn log(record: &LogRecord) {
    match record.level {
        LogLevel::Info => tracing::info!(message = %record.message),
        LogLevel::Warn => tracing::warn!(message = %record.message),
        LogLevel::Error => tracing::error!(message = %record.message),
    }
}

/// Handles `event`, then performs every resulting Effect synchronously and feeds
/// the Events they produce back in, until nothing is pending. Returns the final
/// ViewModel and every Effect the App emitted, in order.
pub fn settle(app: &mut App, event: Event, ports: &Ports) -> (ViewModel, Vec<Effect>) {
    let (mut view, first) = app.handle(event);
    let mut pending: VecDeque<Effect> = first.into();
    let mut emitted = Vec::new();
    while let Some(effect) = pending.pop_front() {
        if let Effect::Log(record) = &effect {
            log(record);
        }
        for follow_up in perform(&effect, ports) {
            let (next_view, effects) = app.handle(follow_up);
            view = next_view;
            pending.extend(effects);
        }
        emitted.push(effect);
    }
    (view, emitted)
}

/// A background thread that performs Effects and sends back their Events.
pub struct Worker {
    effects: SyncSender<Effect>,
    events: Receiver<Event>,
    /// Effects the channel could not take yet, oldest first. The App already
    /// waits for their Events, so they are kept and sent in order, never dropped.
    waiting: VecDeque<Effect>,
}

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("den is still busy with earlier requests; try again shortly")]
    Busy,
    #[error("den's background worker stopped")]
    Stopped,
}

impl Worker {
    pub fn start(ports: Ports) -> Self {
        let (effect_tx, effect_rx) = mpsc::sync_channel::<Effect>(EFFECT_QUEUE_CAPACITY);
        let (event_tx, event_rx) = mpsc::sync_channel::<Event>(EVENT_QUEUE_CAPACITY);
        thread::spawn(move || {
            for effect in effect_rx {
                for event in perform(&effect, &ports) {
                    if event_tx.send(event).is_err() {
                        return; // The UI is gone.
                    }
                }
            }
        });
        Self {
            effects: effect_tx,
            events: event_rx,
            waiting: VecDeque::new(),
        }
    }

    /// Queues an Effect for the worker without blocking the UI. While the
    /// worker's channel is full it waits here, after any earlier ones, until
    /// [`Worker::flush`] can send it. `Busy` only when [`MAX_WAITING_EFFECTS`]
    /// already wait: then `effect` is dropped.
    pub fn submit(&mut self, effect: Effect) -> Result<(), WorkerError> {
        if self.waiting.len() >= MAX_WAITING_EFFECTS {
            return Err(WorkerError::Busy);
        }
        self.waiting.push_back(effect);
        self.flush()
    }

    /// Sends the waiting Effects, in order, until the channel is full. The UI
    /// loop calls it on every pass so they go as soon as the worker has room.
    pub fn flush(&mut self) -> Result<(), WorkerError> {
        while let Some(effect) = self.waiting.pop_front() {
            match self.effects.try_send(effect) {
                Ok(()) => {}
                Err(TrySendError::Full(effect)) => {
                    self.waiting.push_front(effect);
                    return Ok(());
                }
                Err(TrySendError::Disconnected(_)) => {
                    // Nothing will ever perform them.
                    self.waiting.clear();
                    return Err(WorkerError::Stopped);
                }
            }
        }
        Ok(())
    }

    /// How many Effects wait for room in the worker's channel.
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// Events the worker has finished, without waiting.
    pub fn finished(&self) -> impl Iterator<Item = Event> + '_ {
        self.events.try_iter()
    }
}
