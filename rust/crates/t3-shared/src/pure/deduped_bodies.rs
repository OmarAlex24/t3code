//! Blank-and-mark dedup of turn item bodies whose records already carry the same value.

use std::collections::HashMap;

use serde_json::{Map, Value};

/// Looks up the record bodies a turn item's blanked fields may be restored from.
pub trait DedupedBodySource {
    /// The message text carried by the record `id`.
    fn message_text(&self, id: &str) -> Option<&str>;
    /// The checkpoint file summaries carried by the record `id`.
    fn checkpoint_files(&self, id: &str) -> Option<&Vec<Value>>;
    /// The whole subagent record `id`.
    fn subagent(&self, id: &str) -> Option<&Map<String, Value>>;
}

/// Blanks `prompt`/`result` when they equal the earlier subagent record's, marking each with
/// `*Omitted`. Replacing an existing key keeps its position; new markers append.
pub fn dedupe_subagent_bodies(
    value: &Map<String, Value>,
    previous: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let same_as_previous = |key: &str| previous.and_then(|prev| prev.get(key)) == value.get(key);
    let prompt = is_non_empty_string(value.get("prompt")) && same_as_previous("prompt");
    let result = is_not_null(value.get("result")) && same_as_previous("result");
    if !prompt && !result {
        return value.clone();
    }
    let mut out = value.clone();
    if prompt {
        out.insert("prompt".to_string(), Value::String(String::new()));
        out.insert("promptOmitted".to_string(), Value::Bool(true));
    }
    if result {
        out.insert("result".to_string(), Value::Null);
        out.insert("resultOmitted".to_string(), Value::Bool(true));
    }
    out
}

/// Restores marked bodies from the earlier subagent record; a missing record, or one whose field
/// is itself still marked, leaves the body blank and marked.
pub fn restore_subagent_bodies(
    value: &Map<String, Value>,
    previous: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let Some(previous) = previous else {
        return value.clone();
    };
    let prompt = is_marked(value, "promptOmitted") && !is_marked(previous, "promptOmitted");
    let result = is_marked(value, "resultOmitted") && !is_marked(previous, "resultOmitted");
    if !prompt && !result {
        return value.clone();
    }
    let mut rest = value.clone();
    rest.shift_remove("promptOmitted");
    rest.shift_remove("resultOmitted");
    if prompt {
        if let Some(prompt) = previous.get("prompt") {
            rest.insert("prompt".to_string(), prompt.clone());
        }
    } else if is_marked(value, "promptOmitted") {
        rest.insert("promptOmitted".to_string(), Value::Bool(true));
    }
    if result {
        if let Some(result) = previous.get("result") {
            rest.insert("result".to_string(), result.clone());
        }
    } else if is_marked(value, "resultOmitted") {
        rest.insert("resultOmitted".to_string(), Value::Bool(true));
    }
    rest
}

/// Blanks a turn item's body when the source record carries an equal value.
pub fn dedupe_turn_item_bodies(
    item: &Map<String, Value>,
    source: &impl DedupedBodySource,
) -> Map<String, Value> {
    match item.get("type").and_then(Value::as_str) {
        Some("user_message" | "assistant_message") => {
            let text = item.get("text");
            let id = item.get("messageId").and_then(Value::as_str).unwrap_or("");
            if is_non_empty_string(text) && source.message_text(id) == text.and_then(Value::as_str)
            {
                let mut out = item.clone();
                out.insert("text".to_string(), Value::String(String::new()));
                out.insert("textOmitted".to_string(), Value::Bool(true));
                out
            } else {
                item.clone()
            }
        }
        Some("checkpoint") => {
            let id = item
                .get("checkpointId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let files = item.get("files").and_then(Value::as_array);
            let matches = files.is_some_and(|files| {
                !files.is_empty()
                    && source
                        .checkpoint_files(id)
                        .is_some_and(|record| same_checkpoint_files(record, files))
            });
            if matches {
                let mut out = item.clone();
                out.insert("files".to_string(), Value::Array(Vec::new()));
                out.insert("filesOmitted".to_string(), Value::Bool(true));
                out
            } else {
                item.clone()
            }
        }
        Some("subagent") => {
            let id = item.get("subagentId").and_then(Value::as_str).unwrap_or("");
            dedupe_subagent_bodies(item, source.subagent(id))
        }
        _ => item.clone(),
    }
}

/// Restores a turn item's marked bodies from the source record.
pub fn restore_turn_item_bodies(
    item: &Map<String, Value>,
    source: &impl DedupedBodySource,
) -> Map<String, Value> {
    match item.get("type").and_then(Value::as_str) {
        Some("user_message" | "assistant_message") => {
            let id = item.get("messageId").and_then(Value::as_str).unwrap_or("");
            let text = if is_marked(item, "textOmitted") {
                source.message_text(id)
            } else {
                None
            };
            let Some(text) = text else {
                return item.clone();
            };
            let mut rest = item.clone();
            rest.shift_remove("textOmitted");
            rest.insert("text".to_string(), Value::String(text.to_string()));
            rest
        }
        Some("checkpoint") => {
            let id = item
                .get("checkpointId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let files = if is_marked(item, "filesOmitted") {
                source.checkpoint_files(id)
            } else {
                None
            };
            let Some(files) = files else {
                return item.clone();
            };
            let mut rest = item.clone();
            rest.shift_remove("filesOmitted");
            rest.insert("files".to_string(), Value::Array(files.clone()));
            rest
        }
        Some("subagent") => {
            if is_marked(item, "promptOmitted") || is_marked(item, "resultOmitted") {
                let id = item.get("subagentId").and_then(Value::as_str).unwrap_or("");
                restore_subagent_bodies(item, source.subagent(id))
            } else {
                item.clone()
            }
        }
        _ => item.clone(),
    }
}

/// Blanks marked bodies across a thread projection, mapping each local item once.
pub fn dedupe_snapshot_bodies(projection: &Map<String, Value>) -> Map<String, Value> {
    let source = ProjectionBodySource::from_projection(projection);
    map_local_turn_items(projection, &|item| dedupe_turn_item_bodies(item, &source))
}

/// Restores marked bodies across a decoded thread projection before reducers or caches see it.
pub fn restore_snapshot_bodies(projection: &Map<String, Value>) -> Map<String, Value> {
    let source = ProjectionBodySource::from_projection(projection);
    map_local_turn_items(projection, &|item| restore_turn_item_bodies(item, &source))
}

/// A snapshot's own records (`messages`, `checkpoints`, `subagents`) as a body source.
struct ProjectionBodySource<'a> {
    messages: HashMap<&'a str, &'a str>,
    checkpoints: HashMap<&'a str, &'a Vec<Value>>,
    subagents: HashMap<&'a str, &'a Map<String, Value>>,
}

impl<'a> ProjectionBodySource<'a> {
    fn from_projection(projection: &'a Map<String, Value>) -> Self {
        let messages = projection
            .get("messages")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| Some((row.get("id")?.as_str()?, row.get("text")?.as_str()?)))
                    .collect::<HashMap<&str, &str>>()
            })
            .unwrap_or_default();
        let checkpoints = projection
            .get("checkpoints")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        Some((row.get("id")?.as_str()?, row.get("files")?.as_array()?))
                    })
                    .collect::<HashMap<&str, &Vec<Value>>>()
            })
            .unwrap_or_default();
        let subagents = projection
            .get("subagents")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| Some((row.get("id")?.as_str()?, row.as_object()?)))
                    .collect::<HashMap<&str, &Map<String, Value>>>()
            })
            .unwrap_or_default();
        Self {
            messages,
            checkpoints,
            subagents,
        }
    }
}

impl DedupedBodySource for ProjectionBodySource<'_> {
    fn message_text(&self, id: &str) -> Option<&str> {
        self.messages.get(id).copied()
    }

    fn checkpoint_files(&self, id: &str) -> Option<&Vec<Value>> {
        self.checkpoints.get(id).copied()
    }

    fn subagent(&self, id: &str) -> Option<&Map<String, Value>> {
        self.subagents.get(id).copied()
    }
}

/// Maps one turn item to its replacement.
type ItemMapper<'a> = dyn Fn(&'a Map<String, Value>) -> Map<String, Value> + 'a;

/// Maps each local row's item and every `turnItems` entry; other rows belong to another thread
/// and stay untouched.
fn map_local_turn_items<'a>(
    projection: &'a Map<String, Value>,
    map: &ItemMapper<'a>,
) -> Map<String, Value> {
    let thread_id = projection
        .get("thread")
        .and_then(|thread| thread.get("id"))
        .and_then(Value::as_str);
    let mut out = projection.clone();
    let visible = projection
        .get("visibleTurnItems")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| {
                    let row_obj = row.as_object();
                    let keep = row_obj.is_some_and(|obj| {
                        obj.get("visibility").and_then(Value::as_str) != Some("local")
                            && obj.get("sourceThreadId").and_then(Value::as_str) != thread_id
                    });
                    match (
                        keep,
                        row_obj
                            .and_then(|obj| obj.get("item"))
                            .and_then(Value::as_object),
                    ) {
                        (true, _) | (_, None) => row.clone(),
                        (false, Some(item)) => {
                            let mut next_row = row_obj.cloned().unwrap_or_default();
                            next_row.insert("item".to_string(), Value::Object(map(item)));
                            Value::Object(next_row)
                        }
                    }
                })
                .collect::<Vec<Value>>()
        });
    if let Some(visible) = visible {
        out.insert("visibleTurnItems".to_string(), Value::Array(visible));
    }
    let turn_items = projection
        .get("turnItems")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_object)
                .map(|item| Value::Object(map(item)))
                .collect::<Vec<Value>>()
        });
    if let Some(turn_items) = turn_items {
        out.insert("turnItems".to_string(), Value::Array(turn_items));
    }
    out
}

fn is_non_empty_string(value: Option<&Value>) -> bool {
    !matches!(value, Some(Value::String(text)) if text.is_empty())
}

fn is_not_null(value: Option<&Value>) -> bool {
    !matches!(value, Some(Value::Null))
}

fn is_marked(map: &Map<String, Value>, key: &str) -> bool {
    map.get(key) == Some(&Value::Bool(true))
}

fn same_checkpoint_files(left: &[Value], right: &[Value]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            ["path", "kind", "additions", "deletions"]
                .iter()
                .all(|field| left.get(*field) == right.get(*field))
        })
}
