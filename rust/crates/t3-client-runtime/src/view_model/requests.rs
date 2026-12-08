//! Runtime requests in the timeline: approval cards and user-input cards, joined from the
//! projection's `runtimeRequests` and the `approval_request` / `user_input_request` turn items
//! that describe them (`threadRequests.ts`'s `derivePendingThreadRequests`), plus the answers a
//! user-input card submits (`pendingUserInput.ts`'s `buildPendingUserInputAnswers`).

use std::collections::HashMap;
use std::hash::BuildHasher;

use serde_json::{Map, Value};

use crate::commands::ApprovalDecision;

/// Where a request stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestState {
    /// Waiting on the user; `can_respond` is false once the provider process that asked is gone.
    Pending {
        /// Whether an answer can still reach the provider.
        can_respond: bool,
    },
    /// Answered; the text says how ("Approved", "Declined", "Answered").
    Resolved(String),
    /// Expired or cancelled before an answer.
    Closed(String),
}

impl RequestState {
    /// Whether the card takes an answer now.
    #[must_use]
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Pending { can_respond: true })
    }
}

/// One way to answer an approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalChoice {
    /// The decision it sends.
    pub decision: ApprovalDecision,
    /// The button label.
    pub label: String,
}

/// An approval request card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalCard {
    /// The turn item id (or the request id when no item describes it).
    pub id: String,
    /// The runtime request id an answer names.
    pub request_id: String,
    /// The request kind (`command`, `file-change`, ...).
    pub kind: String,
    /// "Command approval", "File change approval", ...
    pub title: String,
    /// What is being approved: the command, the file, the permission.
    pub detail: Option<String>,
    /// Why the agent asks.
    pub reason: Option<String>,
    /// The answers on offer, the provider's own or Deny / Always allow / Approve.
    pub choices: Vec<ApprovalChoice>,
    /// Where it stands.
    pub state: RequestState,
}

/// One option of a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputOption {
    /// The label.
    pub label: String,
    /// The explanation under it.
    pub description: String,
    /// What choosing it answers: the provider's `value` verbatim, else the label.
    pub value: String,
}

/// One question of a user-input request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputQuestion {
    /// The id answers are keyed by.
    pub id: String,
    /// The short header.
    pub header: String,
    /// The question.
    pub question: String,
    /// The options.
    pub options: Vec<InputOption>,
    /// Whether several options may be chosen.
    pub multi_select: bool,
    /// Whether a typed answer is accepted.
    pub allow_custom: bool,
    /// Whether the question needs an answer.
    pub required: bool,
    /// The fewest options a required multi-select takes; typed text cannot stand in for them.
    pub min_selections: Option<usize>,
    /// The typed answer the field starts with; once set, the typed text is sent untrimmed.
    pub initial_answer: Option<String>,
}

impl InputQuestion {
    /// Whether typed text `custom` answers the question, so its option chips show unchecked
    /// (`isPendingUserInputOptionSelected`).
    #[must_use]
    pub fn custom_overrides_options(&self, custom: &str) -> bool {
        self.allow_custom && !custom.trim().is_empty()
    }
}

/// A user-input request card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInputCard {
    /// The turn item id.
    pub id: String,
    /// The runtime request id an answer names.
    pub request_id: String,
    /// The questions.
    pub questions: Vec<InputQuestion>,
    /// Where it stands.
    pub state: RequestState,
}

/// What the user has entered for one question so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputDraft {
    /// The chosen option values.
    pub selected: Vec<String>,
    /// The typed answer.
    pub custom: String,
}

impl InputDraft {
    /// Chooses (or, in a multi-select, toggles) `value`; a choice clears the typed answer.
    pub fn choose(&mut self, question: &InputQuestion, value: &str) {
        self.custom.clear();
        if question.multi_select {
            if let Some(at) = self.selected.iter().position(|chosen| chosen == value) {
                self.selected.remove(at);
            } else {
                self.selected.push(value.to_owned());
            }
        } else {
            self.selected = vec![value.to_owned()];
        }
    }
}

/// One question's answer, or `None` while it has none (`resolvePendingUserInputAnswer`).
fn resolve_answer(question: &InputQuestion, draft: InputDraft) -> Option<Value> {
    let selections_required =
        question.multi_select && question.required && question.min_selections.is_some();
    let custom = if !question.allow_custom {
        None
    } else if question.initial_answer.is_some() {
        Some(draft.custom)
    } else {
        Some(draft.custom.trim().to_owned()).filter(|custom| !custom.is_empty())
    };
    if let Some(custom) = custom.as_ref().filter(|custom| !custom.is_empty())
        && !selections_required
    {
        return Some(Value::String(custom.clone()));
    }
    if !question.required && question.options.is_empty() {
        return Some(Value::String(String::new()));
    }
    let fallback = custom.map(Value::String);
    if question.multi_select {
        if draft.selected.is_empty() {
            return if selections_required {
                None
            } else {
                fallback.or_else(|| (!question.required).then(|| Value::Array(Vec::new())))
            };
        }
        return (draft.selected.len() >= question.min_selections.unwrap_or(1))
            .then(|| Value::Array(draft.selected.into_iter().map(Value::String).collect()));
    }
    draft
        .selected
        .into_iter()
        .next()
        .map(Value::String)
        .or(fallback)
}

/// The answers to submit keyed by question id, or `None` while a required question has none.
#[must_use]
pub fn build_answers<S: BuildHasher>(
    questions: &[InputQuestion],
    drafts: &HashMap<String, InputDraft, S>,
) -> Option<Map<String, Value>> {
    let mut answers = Map::new();
    for question in questions {
        let draft = drafts.get(&question.id).cloned().unwrap_or_default();
        let answer = resolve_answer(question, draft);
        match answer {
            Some(answer) => {
                answers.insert(question.id.clone(), answer);
            }
            None if !question.required => {}
            None => return None,
        }
    }
    Some(answers)
}

/// One runtime request's status, from `runtimeRequests`.
#[derive(Debug, Clone)]
pub(crate) struct RequestInfo {
    kind: String,
    status: String,
    live: bool,
    decision: Option<String>,
}

/// The projection's runtime requests by id.
pub(crate) fn request_index(requests: &[Value]) -> HashMap<String, RequestInfo> {
    requests
        .iter()
        .filter_map(|request| {
            let text = |key: &str| request.get(key).and_then(Value::as_str);
            Some((
                text("id")?.to_owned(),
                RequestInfo {
                    kind: text("kind").unwrap_or_default().to_owned(),
                    status: text("status").unwrap_or("pending").to_owned(),
                    // `threadRequests.ts`: only a `live` capability can still take an answer.
                    live: request
                        .get("responseCapability")
                        .and_then(|capability| capability.get("type"))
                        .and_then(Value::as_str)
                        == Some("live"),
                    decision: text("decision").map(str::to_owned),
                },
            ))
        })
        .collect()
}

fn decision_words(decision: Option<&str>) -> &'static str {
    match decision {
        Some("accept" | "acceptForSession" | "acceptAlways") => "Approved",
        Some("decline") => "Declined",
        Some("cancel") => "Cancelled",
        _ => "Answered",
    }
}

fn state_of(info: Option<&RequestInfo>) -> RequestState {
    let Some(info) = info else {
        return RequestState::Closed("No longer pending".to_owned());
    };
    match info.status.as_str() {
        "pending" => RequestState::Pending {
            can_respond: info.live,
        },
        "resolved" => RequestState::Resolved(decision_words(info.decision.as_deref()).to_owned()),
        "expired" => RequestState::Closed("Expired".to_owned()),
        _ => RequestState::Closed("Cancelled".to_owned()),
    }
}

fn approval_title(kind: &str) -> &'static str {
    match kind {
        "command" => "Command approval",
        "file-change" => "File change approval",
        "file-read" => "File read approval",
        "permission" => "App permission approval",
        "mcp-elicitation" => "App access approval",
        _ => "Approval",
    }
}

fn default_choices() -> Vec<ApprovalChoice> {
    [
        (ApprovalDecision::Decline, "Deny"),
        (ApprovalDecision::AcceptForSession, "Always allow"),
        (ApprovalDecision::Accept, "Approve"),
    ]
    .into_iter()
    .map(|(decision, label)| ApprovalChoice {
        decision,
        label: label.to_owned(),
    })
    .collect()
}

fn text_of(item: &Value, key: &str) -> Option<String> {
    item.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The card of an `approval_request` item, or of a pending request no item describes.
pub(crate) fn approval_card(
    id: String,
    request_id: &str,
    item: Option<&Value>,
    requests: &HashMap<String, RequestInfo>,
) -> ApprovalCard {
    let info = requests.get(request_id);
    let kind = item
        .and_then(|item| text_of(item, "requestKind"))
        .or_else(|| info.map(|info| info.kind.clone()))
        .unwrap_or_default();
    let choices = item
        .and_then(|item| item.get("options"))
        .and_then(Value::as_array)
        .map(|options| {
            options
                .iter()
                .filter_map(|option| {
                    let decision = ApprovalDecision::parse(option.get("decision")?.as_str()?)?;
                    Some(ApprovalChoice {
                        decision,
                        label: text_of(option, "label")?,
                    })
                })
                .collect::<Vec<_>>()
        })
        .filter(|choices| !choices.is_empty())
        .unwrap_or_else(default_choices);
    ApprovalCard {
        id,
        request_id: request_id.to_owned(),
        title: approval_title(&kind).to_owned(),
        kind,
        detail: item.and_then(|item| text_of(item, "prompt")),
        reason: item.and_then(|item| text_of(item, "reason")),
        choices,
        state: state_of(info),
    }
}

/// The card of a `user_input_request` item.
pub(crate) fn user_input_card(
    id: String,
    item: &Value,
    requests: &HashMap<String, RequestInfo>,
) -> Option<UserInputCard> {
    let request_id = text_of(item, "requestId")?;
    let questions = item
        .get("questions")
        .and_then(Value::as_array)
        .map(|questions| {
            questions
                .iter()
                .filter_map(|question| {
                    let flag = |key: &str| question.get(key).and_then(Value::as_bool);
                    Some(InputQuestion {
                        id: text_of(question, "id")?,
                        header: text_of(question, "header").unwrap_or_default(),
                        question: text_of(question, "question").unwrap_or_default(),
                        options: question
                            .get("options")
                            .and_then(Value::as_array)
                            .map(|options| {
                                options
                                    .iter()
                                    .filter_map(|option| {
                                        let label = text_of(option, "label")?;
                                        Some(InputOption {
                                            // Provider values stay exact, whitespace and all.
                                            value: option
                                                .get("value")
                                                .and_then(Value::as_str)
                                                .map_or_else(|| label.clone(), str::to_owned),
                                            description: text_of(option, "description")
                                                .unwrap_or_default(),
                                            label,
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                        multi_select: flag("multiSelect").unwrap_or(false),
                        allow_custom: flag("allowCustomAnswer").unwrap_or(true),
                        required: flag("required").unwrap_or(true),
                        min_selections: question
                            .get("minSelections")
                            .and_then(Value::as_u64)
                            .and_then(|count| usize::try_from(count).ok()),
                        initial_answer: question
                            .get("initialAnswer")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let mut state = state_of(requests.get(&request_id));
    if item
        .get("questionAnswer")
        .is_some_and(|answer| !answer.is_null())
        && matches!(state, RequestState::Closed(_))
    {
        state = RequestState::Resolved("Answered".to_owned());
    }
    Some(UserInputCard {
        id,
        request_id,
        questions,
        state,
    })
}

/// Pending approval requests whose turn item never arrived; they still need an answer.
pub(crate) fn orphan_approvals(
    requests: &HashMap<String, RequestInfo>,
    described: &std::collections::HashSet<String>,
) -> Vec<ApprovalCard> {
    let mut orphans: Vec<ApprovalCard> = requests
        .iter()
        .filter(|(id, info)| {
            info.status == "pending"
                && !described.contains(*id)
                && !matches!(
                    info.kind.as_str(),
                    "user_input" | "auth_refresh" | "dynamic_tool_call"
                )
        })
        .map(|(id, _)| approval_card(id.clone(), id, None, requests))
        .collect();
    orphans.sort_by(|left, right| left.request_id.cmp(&right.request_id));
    orphans
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn question(id: &str, multi: bool, required: bool) -> InputQuestion {
        InputQuestion {
            id: id.into(),
            header: "H".into(),
            question: "Q?".into(),
            options: vec![
                InputOption {
                    label: "Yes".into(),
                    description: String::new(),
                    value: "yes".into(),
                },
                InputOption {
                    label: "No".into(),
                    description: String::new(),
                    value: "no".into(),
                },
            ],
            multi_select: multi,
            allow_custom: true,
            required,
            min_selections: None,
            initial_answer: None,
        }
    }

    #[test]
    fn answers_follow_pending_user_input_ts() {
        let mut picky = question("m", true, true);
        picky.min_selections = Some(2);
        let mut drafts = HashMap::new();
        let draft = drafts
            .entry("m".to_owned())
            .or_insert_with(InputDraft::default);
        draft.custom = "typed".into();
        draft.choose(&picky, "yes");
        draft.custom = "typed".into();
        assert_eq!(
            build_answers(std::slice::from_ref(&picky), &drafts),
            None,
            "text cannot stand in for the minimum, and one is below it"
        );
        drafts.get_mut("m").unwrap().choose(&picky, "no");
        assert_eq!(
            build_answers(std::slice::from_ref(&picky), &drafts).map(Value::Object),
            Some(json!({"m": ["yes", "no"]}))
        );

        let mut seeded = question("s", false, true);
        seeded.initial_answer = Some("  keep me  ".into());
        let drafts = HashMap::from([(
            "s".to_owned(),
            InputDraft {
                selected: Vec::new(),
                custom: "  keep me  ".into(),
            },
        )]);
        assert_eq!(
            build_answers(&[seeded], &drafts).map(Value::Object),
            Some(json!({"s": "  keep me  "})),
            "an initial answer is sent as typed"
        );

        let card = user_input_card(
            "i".into(),
            &json!({"requestId": "r", "questions": [{"id": "q", "question": "?", "options": [
                {"label": "Space", "value": " padded "}, {"label": "Empty", "value": ""},
                {"label": "Bare"}]}]}),
            &HashMap::new(),
        )
        .expect("a card");
        let values: Vec<&str> = card.questions[0]
            .options
            .iter()
            .map(|option| option.value.as_str())
            .collect();
        assert_eq!(values, [" padded ", "", "Bare"], "values stay verbatim");
        assert!(card.questions[0].custom_overrides_options(" x "));
        assert!(!card.questions[0].custom_overrides_options("  "));
    }

    #[test]
    fn answers_need_every_required_question() {
        let questions = [question("a", false, true), question("b", true, false)];
        let mut drafts = HashMap::new();
        assert_eq!(build_answers(&questions, &drafts), None, "a is unanswered");
        drafts
            .entry("a".to_owned())
            .or_insert_with(InputDraft::default)
            .choose(&questions[0], "yes");
        assert_eq!(
            build_answers(&questions, &drafts).map(Value::Object),
            Some(json!({"a": "yes", "b": []})),
            "an optional multi-select answers none"
        );
        let b = drafts.entry("b".to_owned()).or_default();
        b.choose(&questions[1], "yes");
        b.choose(&questions[1], "no");
        b.choose(&questions[1], "yes");
        drafts.get_mut("a").unwrap().custom = "  maybe  ".into();
        assert_eq!(
            build_answers(&questions, &drafts).map(Value::Object),
            Some(json!({"a": "maybe", "b": ["no"]})),
            "a typed answer wins; toggling twice unchecks"
        );
    }

    #[test]
    fn approval_cards_join_items_and_their_request_status() {
        let requests = request_index(&[
            json!({"id": "r1", "kind": "command", "status": "pending",
                   "responseCapability": {"type": "live", "providerSessionId": "s"}}),
            json!({"id": "r2", "kind": "file-change", "status": "resolved", "decision": "decline",
                   "responseCapability": {"type": "live", "providerSessionId": "s"}}),
            json!({"id": "r3", "kind": "command", "status": "pending",
                   "responseCapability": {"type": "not_resumable", "reason": "gone"}}),
        ]);
        let item = json!({"requestKind": "command", "prompt": "rm -rf build", "reason": "clean",
                          "options": [{"decision": "accept", "label": "Run it"}]});
        let card = approval_card("i1".into(), "r1", Some(&item), &requests);
        assert_eq!(card.title, "Command approval");
        assert_eq!(card.detail.as_deref(), Some("rm -rf build"));
        assert_eq!(card.choices.len(), 1, "the provider's own options win");
        assert!(card.state.is_open());
        let resolved = approval_card("i2".into(), "r2", None, &requests);
        assert_eq!(resolved.state, RequestState::Resolved("Declined".into()));
        assert_eq!(resolved.choices.len(), 3, "Deny, Always allow, Approve");
        let gone = approval_card("i3".into(), "r3", None, &requests);
        assert_eq!(gone.state, RequestState::Pending { can_respond: false });
        let message_only = request_index(&[json!({"id": "r4", "kind": "command",
            "status": "pending", "responseCapability": {"type": "message"}})]);
        assert_eq!(
            approval_card("i4".into(), "r4", None, &message_only).state,
            RequestState::Pending { can_respond: false },
            "only a live capability is actionable"
        );
        let described = std::collections::HashSet::from(["r1".to_owned()]);
        let orphans = orphan_approvals(&requests, &described);
        assert_eq!(
            orphans
                .iter()
                .map(|card| card.request_id.as_str())
                .collect::<Vec<_>>(),
            ["r3"]
        );
    }
}
