//! The `Replay (dev)` driver: a deterministic, network-free stand-in for a real provider agent.
//!
//! It emits the same runtime-event shape a live driver produces, so the EffectWorker bridge,
//! the turn projector and the event sink can be exercised end to end without a subprocess.

use std::time::Duration;

use serde_json::json;
use t3_contracts::js::js_length;
use tokio::sync::{mpsc, watch};

use crate::registry::DEV_REPLAY_DRIVER;
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// The assistant reply prefix the driver sends (`Replay (dev) received: <input>`).
pub const REPLY_PREFIX: &str = "Replay (dev) received: ";

/// The input text that makes the driver emit one tool-call pair before the reply.
pub const TOOL_INPUT: &str = "/replay tool";

/// The item key of the assistant message the driver streams.
pub const ASSISTANT_ITEM_KEY: &str = "assistant-1";

/// The item key of the tool call the driver emits for [`TOOL_INPUT`].
pub const TOOL_ITEM_KEY: &str = "tool-1";

/// The largest chunk, in UTF-16 code units, one [`AssistantDelta`] may carry.
const CHUNK_UTF16_UNITS: usize = 16;

/// Splits `text` into chunks of at most [`CHUNK_UTF16_UNITS`] UTF-16 code units, the way the
/// TS streaming adapters slice assistant text.
fn chunks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut current_units = 0usize;
    for ch in text.chars() {
        let units = js_length(&ch.to_string());
        if current_units + units > CHUNK_UTF16_UNITS {
            out.push(std::mem::take(&mut current));
            current_units = 0;
        }
        current.push(ch);
        current_units += units;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Sends one runtime event, mapping a dropped receiver to a transport failure.
fn send(
    events: &mpsc::UnboundedSender<ProviderRuntimeEvent>,
    event: ProviderRuntimeEvent,
) -> Result<(), ProviderError> {
    events
        .send(event)
        .map_err(|_| ProviderError::Transport("the turn event receiver is gone".to_owned()))
}

/// `Replay (dev)`: streams a canned reply as [`AssistantDelta`] chunks of at most 16 characters.
#[derive(Debug, Clone)]
pub struct ReplayDriver {
    chunk_delay: Duration,
}

impl Default for ReplayDriver {
    fn default() -> Self {
        Self {
            chunk_delay: Duration::ZERO,
        }
    }
}

impl ReplayDriver {
    /// A driver with no delay between chunks.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Delays [`Duration`] between chunks, so an interrupt lands mid-stream.
    #[must_use]
    pub fn with_chunk_delay(mut self, chunk_delay: Duration) -> Self {
        self.chunk_delay = chunk_delay;
        self
    }
}

impl ProviderDriver for ReplayDriver {
    fn kind(&self) -> &str {
        DEV_REPLAY_DRIVER
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        send(
            &events,
            ProviderRuntimeEvent::SessionReady {
                native_thread_id: format!("replay-session:{}", request.run_id),
            },
        )?;
        send(
            &events,
            ProviderRuntimeEvent::TurnStarted {
                native_turn_id: format!("replay-turn:{}", request.run_id),
            },
        )?;
        if request.input_text == TOOL_INPUT {
            send(
                &events,
                ProviderRuntimeEvent::ToolCallStarted {
                    item_key: TOOL_ITEM_KEY.to_owned(),
                    title: "replay tool".to_owned(),
                    input: json!({ "text": request.input_text }),
                    kind: None,
                },
            )?;
            send(
                &events,
                ProviderRuntimeEvent::ToolCallCompleted {
                    item_key: TOOL_ITEM_KEY.to_owned(),
                    output: json!("replay tool output"),
                    success: true,
                },
            )?;
        }
        let reply = format!("{REPLY_PREFIX}{}", request.input_text);
        for chunk in chunks(&reply) {
            let stopped = *interrupt.borrow();
            if stopped {
                send(&events, ProviderRuntimeEvent::TurnInterrupted)?;
                return Ok(());
            }
            if !self.chunk_delay.is_zero() {
                tokio::time::sleep(self.chunk_delay).await;
            }
            send(
                &events,
                ProviderRuntimeEvent::AssistantDelta {
                    item_key: ASSISTANT_ITEM_KEY.to_owned(),
                    text: chunk,
                },
            )?;
        }
        send(
            &events,
            ProviderRuntimeEvent::AssistantCompleted {
                item_key: ASSISTANT_ITEM_KEY.to_owned(),
            },
        )?;
        send(
            &events,
            ProviderRuntimeEvent::TurnCompleted {
                stop_reason: "end_turn".to_owned(),
            },
        )?;
        Ok(())
    }
}
