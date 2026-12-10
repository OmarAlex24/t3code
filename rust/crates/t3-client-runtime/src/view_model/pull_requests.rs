//! A thread's linked pull requests as the web client lists them: `resolveThreadPullRequestChains`,
//! `pullRequestListLines` and `resolveThreadCurrentPullRequest` (`source-control-core`'s
//! `threadPullRequests.ts`). The sidebar's hover card and the details card's Git section read them.

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use t3_contracts::DateTimeUtc;
use t3_contracts::orchestration_v2::OrchestrationV2ThreadShell as Thread;

use super::PullRequestState;

/// How a chain of pull requests formed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainKind {
    /// A stack the forge reports (`stack`).
    Native,
    /// Branches that build on each other (`chain`).
    Derived,
}

/// The `stack · N` (or `chain · N`) tag on a chain's first line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineStack {
    /// How the chain formed.
    pub kind: ChainKind,
    /// How many layers it has.
    pub size: usize,
}

/// A pull request's checks rollup (`PullRequestChecksState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChecksState {
    /// Every check passed.
    Passing,
    /// A check failed.
    Failing,
    /// Checks still run.
    Pending,
}

/// One listed pull request (`PullRequestListLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestLine {
    /// Its number.
    pub number: u64,
    /// Where it opens.
    pub url: String,
    /// Its title once synced, else its repository.
    pub title: String,
    /// Its state once synced.
    pub state: Option<PullRequestState>,
    /// Its checks once synced.
    pub checks: Option<ChecksState>,
    /// Its depth in its chain: 0 for the base.
    pub depth: usize,
    /// The chain's tag, on a chain's first line only.
    pub stack: Option<LineStack>,
}

struct Chain<'a> {
    kind: ChainKind,
    layers: Vec<&'a Value>,
    depths: Vec<usize>,
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn snapshot(link: &Value) -> Option<&Value> {
    link.get("snapshot").filter(|snapshot| !snapshot.is_null())
}

fn number(link: &Value) -> Option<u64> {
    link.get("number").and_then(Value::as_u64)
}

fn instant(raw: Option<&str>) -> Option<i64> {
    raw.and_then(|raw| DateTimeUtc::parse(raw).ok())
        .map(DateTimeUtc::epoch_millis)
}

/// `normalizedKeyOf`'s repository part, which ties a stack or a branch chain to one repository.
fn repository_key(link: &Value) -> String {
    format!(
        "{}/{}",
        text(link, "host").unwrap_or_default().to_lowercase(),
        text(link, "repository").unwrap_or_default().to_lowercase()
    )
}

/// `threadPullRequestKeyOf`.
fn identity(link: &Value) -> (String, Option<u64>) {
    (repository_key(link), number(link))
}

/// A pull request's state, as its snapshot reports it.
pub(super) fn state_of(snapshot: &Value) -> Option<PullRequestState> {
    if snapshot.get("isDraft").and_then(Value::as_bool) == Some(true) {
        return Some(PullRequestState::Draft);
    }
    match text(snapshot, "state")? {
        "open" => Some(PullRequestState::Open),
        "merged" => Some(PullRequestState::Merged),
        "closed" => Some(PullRequestState::Closed),
        _ => None,
    }
}

fn is_open(link: &Value) -> bool {
    snapshot(link).is_none_or(|snapshot| text(snapshot, "state") == Some("open"))
}

/// `latestUpdatedAt`: the snapshot's update, else when it was linked.
fn updated_at(link: &Value) -> i64 {
    instant(
        snapshot(link)
            .and_then(|snapshot| text(snapshot, "updatedAt"))
            .or_else(|| text(link, "linkedAt")),
    )
    .unwrap_or(0)
}

fn linked_at(link: &Value) -> i64 {
    instant(text(link, "linkedAt")).unwrap_or(0)
}

/// `landedBeforeLinked`: a pull request that merged or closed before its parent was linked does
/// not hang under it.
fn landed_before_linked(link: &Value, parent: &Value) -> bool {
    let Some(snapshot) = snapshot(link) else {
        return false;
    };
    if text(snapshot, "state") == Some("open") {
        return false;
    }
    let landed = instant(text(snapshot, "mergedAt").or_else(|| text(snapshot, "closedAt")));
    matches!((landed, instant(text(parent, "linkedAt"))), (Some(landed), Some(linked)) if landed < linked)
}

/// `visibleThreadPullRequests`: the thread's links but a dismissed stack member, each with its
/// number.
pub(super) fn visible_links(thread: &Thread) -> Vec<&Value> {
    thread
        .pull_requests
        .as_ref()
        .and_then(Option::as_ref)
        .into_iter()
        .flatten()
        .filter(|link| text(link, "source") != Some("stack-dismissed"))
        .filter(|link| number(link).is_some())
        .collect()
}

/// The native stacks among the visible links, each in the forge's layer order, with the links
/// they place.
fn native_chains<'a>(
    visible: &[&'a Value],
    placed: &mut HashSet<(String, Option<u64>)>,
) -> Vec<Chain<'a>> {
    let mut out = Vec::new();
    let mut stacks: Vec<(String, Vec<&'a Value>)> = Vec::new();
    for link in visible {
        let Some(stack) = link.get("stack").and_then(|stack| text(stack, "id")) else {
            continue;
        };
        let key = format!("{}#stack:{stack}", repository_key(link));
        match stacks.iter_mut().find(|(held, _)| *held == key) {
            Some((_, members)) => members.push(link),
            None => stacks.push((key, vec![link])),
        }
    }
    for (_, mut members) in stacks {
        let numbers: HashSet<u64> = members.iter().filter_map(|member| number(member)).collect();
        let layers_of = |member: &Value| -> Vec<u64> {
            member
                .get("stack")
                .and_then(|stack| stack.get("layers"))
                .and_then(Value::as_array)
                .map(|layers| layers.iter().filter_map(number).collect())
                .unwrap_or_default()
        };
        // Saved snapshots can lag behind newer members of the same stack.
        let mut layers = layers_of(members[0]);
        let mut coverage = layers.iter().filter(|n| numbers.contains(n)).count();
        for member in &members[1..] {
            let candidate = layers_of(member);
            let covers = candidate.iter().filter(|n| numbers.contains(n)).count();
            if covers > coverage || (covers == coverage && candidate.len() > layers.len()) {
                layers = candidate;
                coverage = covers;
            }
        }
        let order = |link: &Value| {
            number(link)
                .and_then(|n| layers.iter().position(|layer| *layer == n))
                .unwrap_or(layers.len())
        };
        members.sort_by_key(|member| order(member));
        placed.extend(members.iter().map(|member| identity(member)));
        let depths = (0..members.len()).collect();
        out.push(Chain {
            kind: ChainKind::Native,
            layers: members,
            depths,
        });
    }
    out
}

/// `resolveThreadPullRequestChains`: one chain per native stack (in the forge's layer order),
/// then one per base of the chains the snapshots' head and base branches form, then one for each
/// link no chain took.
fn chains<'a>(visible: &[&'a Value]) -> Vec<Chain<'a>> {
    let mut placed = HashSet::new();
    let mut out = native_chains(visible, &mut placed);
    let remaining: Vec<&Value> = visible
        .iter()
        .copied()
        .filter(|link| !placed.contains(&identity(link)))
        .collect();
    let branch = |link: &Value, branch: &str| format!("{}:{branch}", repository_key(link));
    let mut by_head: HashMap<String, Option<usize>> = HashMap::new();
    for (index, link) in remaining.iter().enumerate() {
        if let Some(head) = snapshot(link).and_then(|snapshot| text(snapshot, "headBranch")) {
            by_head
                .entry(branch(link, head))
                .and_modify(|slot| *slot = None)
                .or_insert(Some(index));
        }
    }
    let parent_of = |index: usize| {
        let link = remaining[index];
        let base = snapshot(link).and_then(|snapshot| text(snapshot, "baseBranch"))?;
        let parent = (*by_head.get(&branch(link, base))?)?;
        (parent != index && !landed_before_linked(link, remaining[parent])).then_some(parent)
    };
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    for index in 0..remaining.len() {
        if let Some(parent) = parent_of(index) {
            children.entry(parent).or_default().push(index);
        }
    }
    for base in (0..remaining.len()).filter(|&index| parent_of(index).is_none()) {
        let (mut layers, mut depths) = (Vec::new(), Vec::new());
        let mut pending = vec![(base, 0)];
        while let Some((next, depth)) = pending.pop() {
            // Two links with one identity would otherwise share a child list forever.
            if !placed.insert(identity(remaining[next])) {
                continue;
            }
            layers.push(remaining[next]);
            depths.push(depth);
            for child in children.get(&next).into_iter().flatten().rev() {
                pending.push((*child, depth + 1));
            }
        }
        if !layers.is_empty() {
            out.push(Chain {
                kind: ChainKind::Derived,
                layers,
                depths,
            });
        }
    }
    for link in remaining {
        if placed.insert(identity(link)) {
            out.push(Chain {
                kind: ChainKind::Derived,
                layers: vec![link],
                depths: vec![0],
            });
        }
    }
    out
}

/// How many chains the visible links form (the sidebar badge reads one as a stack).
pub(super) fn chain_count(visible: &[&Value]) -> usize {
    chains(visible).len()
}

fn line(link: &Value, depth: usize, stack: Option<LineStack>) -> PullRequestLine {
    let snapshot = snapshot(link);
    PullRequestLine {
        number: number(link).unwrap_or_default(),
        url: text(link, "url").unwrap_or_default().to_owned(),
        title: snapshot
            .and_then(|snapshot| text(snapshot, "title"))
            .or_else(|| text(link, "repository"))
            .unwrap_or_default()
            .to_owned(),
        state: snapshot.and_then(state_of),
        checks: snapshot
            .and_then(|snapshot| text(snapshot, "checksState"))
            .and_then(|checks| match checks {
                "passing" => Some(ChecksState::Passing),
                "failing" => Some(ChecksState::Failing),
                "pending" => Some(ChecksState::Pending),
                _ => None,
            }),
        depth,
        stack,
    }
}

/// `pullRequestListLines`: the chains newest-updated first, each layer a line, the first of a
/// chain of several tagged with its kind and size; each with its link's identity.
fn keyed_lines(chains: &[Chain<'_>]) -> Vec<((String, Option<u64>), PullRequestLine)> {
    let mut ordered: Vec<(usize, i64)> = chains
        .iter()
        .enumerate()
        .map(|(index, chain)| {
            let newest = chain.layers.iter().map(|link| updated_at(link)).max();
            (index, newest.unwrap_or(i64::MIN))
        })
        .collect();
    ordered
        .sort_by(|(left, left_at), (right, right_at)| right_at.cmp(left_at).then(left.cmp(right)));
    ordered
        .into_iter()
        .flat_map(|(index, _)| {
            let chain = &chains[index];
            chain
                .layers
                .iter()
                .zip(&chain.depths)
                .enumerate()
                .map(|(at, (link, depth))| {
                    let stack = (at == 0 && chain.layers.len() > 1).then_some(LineStack {
                        kind: chain.kind,
                        size: chain.layers.len(),
                    });
                    (identity(link), line(link, *depth, stack))
                })
        })
        .collect()
}

/// The thread's linked pull requests as lists show them (`pullRequestListLines`).
#[must_use]
pub fn list_lines(thread: &Thread) -> Vec<PullRequestLine> {
    keyed_lines(&chains(&visible_links(thread)))
        .into_iter()
        .map(|(_, line)| line)
        .collect()
}

/// A chain's layers from its top (`layersFromTop`): deepest first, later before earlier.
fn layers_from_top<'a>(chain: &Chain<'a>) -> Vec<&'a Value> {
    let mut layers: Vec<(usize, usize, &Value)> = chain
        .layers
        .iter()
        .zip(&chain.depths)
        .enumerate()
        .map(|(index, (link, depth))| (index, *depth, *link))
        .collect();
    layers.sort_by(|left, right| right.1.cmp(&left.1).then(right.0.cmp(&left.0)));
    layers.into_iter().map(|(_, _, link)| link).collect()
}

/// `resolveThreadCurrentPullRequestLink`: the one open pull request; with several open, the top
/// of the open chain linked last; with none open, a lone chain's top, else the latest updated.
fn current<'a>(visible: &[&'a Value], chains: &[Chain<'a>]) -> Option<&'a Value> {
    let open: Vec<&Value> = visible
        .iter()
        .copied()
        .filter(|link| is_open(link))
        .collect();
    if let [only] = open.as_slice() {
        return Some(only);
    }
    if open.len() > 1 {
        let mut open_chains: Vec<(usize, i64, Vec<&Value>)> = chains
            .iter()
            .map(|chain| {
                layers_from_top(chain)
                    .into_iter()
                    .filter(|link| is_open(link))
                    .collect::<Vec<_>>()
            })
            .filter(|layers| !layers.is_empty())
            .enumerate()
            .map(|(index, layers)| {
                let newest = layers.iter().map(|link| linked_at(link)).max();
                (index, newest.unwrap_or(i64::MIN), layers)
            })
            .collect();
        open_chains.sort_by(|left, right| right.1.cmp(&left.1).then(left.0.cmp(&right.0)));
        return open_chains
            .into_iter()
            .next()
            .and_then(|(_, _, layers)| layers.into_iter().next());
    }
    if let [chain] = chains {
        return layers_from_top(chain).into_iter().next();
    }
    let mut latest = *visible.first()?;
    for link in &visible[1..] {
        if updated_at(link) > updated_at(latest) {
            latest = link;
        }
    }
    Some(latest)
}

/// The details card's pull request rows (`ThreadDetailsThreadPrRows`): the current pull request
/// first, then every other line in list order, behind its `Show N more`.
#[must_use]
pub fn details_lines(thread: &Thread) -> Vec<PullRequestLine> {
    let visible = visible_links(thread);
    let chains = chains(&visible);
    let Some(current) = current(&visible, &chains) else {
        return Vec::new();
    };
    let key = identity(current);
    std::iter::once(line(current, 0, None))
        .chain(
            keyed_lines(&chains)
                .into_iter()
                .filter(|(held, _)| *held != key)
                .map(|(_, line)| line),
        )
        .collect()
}
